import { mount } from "svelte";
import App from "./App.svelte";
import "./shell.css";

declare const __VELME__: { id: string; worker: string; glue: string; workerSource: string; glueSource: string };
const pin = __VELME__;
const entry = document.querySelector<HTMLScriptElement>('script[type="module"]')!;
const manifestDigest = entry.dataset.manifestSha256;
const integrity = entry.integrity;
const protocol = "velme-web/1";
const maxFrame = 32 * 1024 * 1024;
const limit = "browser_resource_limit";
const deadline = 30_000;
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
type Role = "build" | "execution";
type Operation = "check" | "run" | "preview";
type Instance = { worker: Worker; workerId: number };
type Approval = (scope: Readonly<Record<string, unknown>>) => boolean | Promise<boolean>;

async function asset(path: string, cap: number) {
  const response = await fetch("/" + path, {
    signal: AbortSignal.timeout(deadline), redirect: "error", credentials: "omit", referrerPolicy: "no-referrer",
  });
  if (!response.ok || !response.body) throw Error("missing release");
  const reader = response.body.getReader();
  const bytes = new Uint8Array(cap);
  let used = 0;
  try {
    for (let i = 0; i <= cap; i++) {
      const { value, done } = await reader.read();
      if (done) return bytes.slice(0, used).buffer;
      if (!value.length || value.length > cap - used) throw Error(limit);
      bytes.set(value, used);
      used += value.length;
      if (path.endsWith(".wasm")) document.querySelector("#bytes")!.textContent = `Downloaded ${used} bytes`;
    }
    throw Error(limit);
  } finally {
    await reader.cancel();
  }
}

function hex(bytes: Uint8Array) {
  return Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
}

async function sha256(bytes: ArrayBuffer) {
  return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes)));
}

async function runtime() {
  const raw = await asset("manifest.json", 1024 * 1024);
  if (await sha256(raw) !== manifestDigest || !integrity.startsWith("sha256-")) throw Error("mixed manifest");
  const controllerDigest = hex(Uint8Array.from(atob(integrity.slice(7)), c => c.charCodeAt(0)));
  const json = decoder.decode(raw);
  const manifest = JSON.parse(json);
  const base = "releases/" + pin.id + "/";
  const wasm = base + "velme_web_bg.wasm";
  const worker = base + "worker-" + pin.worker + ".mjs";
  const glue = base + "velme_web-" + pin.glue + ".js";
  const hashes = manifest.sha256;
  if (manifest.release_id !== pin.id || hashes[wasm] !== pin.id || hashes["velme_web_bg.wasm"] !== pin.id ||
      hashes[worker] !== pin.worker || hashes["worker.mjs"] !== pin.worker ||
      hashes[glue] !== pin.glue || hashes["velme_web.js"] !== pin.glue ||
      !controllerDigest || hashes[manifest.controller] !== controllerDigest ||
      "/" + manifest.controller !== new URL(import.meta.url).pathname) throw Error("mixed manifest");
  const bytes = await asset(wasm, maxFrame);
  if (await sha256(bytes) !== pin.id) throw Error("mixed WASM");
  return { url: "/" + worker, bytes, json };
}

// Match worker.rs Header before changing preview or files. JSON.parse alone collapses
// duplicate keys and normalizes integer tokens the Rust decoder would reject.
function parseHeader(bytes: Uint8Array) {
  const invalid = Error("malformed_protocol");
  let text, header;
  try {
    text = decoder.decode(bytes);
    header = JSON.parse(text);
  } catch { throw invalid; }
  const seen = new Set<string>();
  let field = "";
  for (const [token] of text.matchAll(/"(?:[^"\\]|\\.)*"\s*:?|-?\d[\d.eE+-]*/g)) {
    if (token.endsWith(":")) {
      field = JSON.parse(token.slice(0, -1));
      if (seen.has(field)) throw invalid;
      seen.add(field);
    } else if (token.startsWith('"')) {
      // Header strings other than owned fingerprints are borrowed directly from the wire.
      if (field !== "artifacts" && token.includes("\\")) throw invalid;
    } else if (!/^\d+$/.test(token)) throw invalid;
  }
  const strings = (values: unknown) => Array.isArray(values) && values.every(v => typeof v === "string");
  const pair = (v: unknown) => Array.isArray(v) && v.length === 2 &&
    v.every(Number.isSafeInteger) && v[0] <= 65535 && v[1] <= 0xffffffff;
  if ((seen.has("lock_path") && typeof header?.lock_path !== "string") ||
      seen.size !== (seen.has("lock_path") ? 14 : 13) || header?.protocol !== protocol || header.build !== pin.id ||
      typeof header.path !== "string" || typeof header.goal !== "string" ||
      typeof header.trace !== "boolean" || typeof header.preview !== "boolean" ||
      !Number.isSafeInteger(header.files) || header.files > 0xffffffff ||
      !strings(header.artifacts) || !header.artifacts.every((v: string) => /^b3:[0-9a-f]{64}$/.test(v)) ||
      ![header.fetch, header.send, header.read, header.write].every(strings) ||
      !Array.isArray(header.fixtures) || !header.fixtures.every(pair)) throw invalid;
  return header;
}

// Keep the complete project frame as the restart snapshot. File sections precede fixtures.
function unpack(frame: Uint8Array) {
  if (!(frame instanceof Uint8Array) || !(frame.buffer instanceof ArrayBuffer) ||
      frame.buffer.byteLength > maxFrame) throw Error(limit);
  const view = new DataView(frame.buffer, frame.byteOffset, frame.length);
  let offset = 0;
  function section() {
    const length = view.getUint32(offset, true);
    const start = offset + 4;
    offset = start + length;
    if (offset > frame.length) throw Error("malformed_protocol");
    return frame.subarray(start, offset);
  }
  const first = section();
  if (first.length > 65536) throw Error(limit);
  const header = parseHeader(first);
  if (header.files > 1000) throw Error(limit);
  const projectStart = offset;
  for (let i = 0; i < 4 + header.artifacts.length; i++) section();
  const project = frame.subarray(projectStart, offset);
  const files = new Map<string, string>();
  for (let i = 0; i < header.files; i++) files.set(decoder.decode(section()), decoder.decode(section()));
  if (files.size !== header.files) throw Error("malformed_protocol");
  return { header, project, files, fixtures: frame.subarray(offset) };
}

function snapshot(frame: Uint8Array, preview: boolean, changes: [string, string][]) {
  const { header, project, files, fixtures } = unpack(frame);
  for (const [name, text] of changes) files.set(name, text);
  if (files.size > 1000) throw Error(limit);
  const first = encoder.encode(JSON.stringify({ ...header, preview, trace: !preview && header.trace, files: files.size }));
  if (first.length > 65536) throw Error(limit);
  const fields = Array.from(files).flat().map(text => encoder.encode(text));
  const size = fields.reduce((n, field) => n + 4 + field.length, 4 + first.length + project.length + fixtures.length);
  if (size > maxFrame) throw Error(limit);
  const bytes = new Uint8Array(size);
  const view = new DataView(bytes.buffer);
  let offset = 0;
  function append(field: Uint8Array) {
    view.setUint32(offset, field.length, true);
    bytes.set(field, offset + 4);
    offset += 4 + field.length;
  }
  append(first);
  bytes.set(project, offset);
  offset += project.length;
  for (const field of fields) append(field);
  bytes.set(fixtures, offset);
  return bytes;
}

export class Controller {
  #instances = new Map<Role, Instance>();
  #runtime?: Awaited<ReturnType<typeof runtime>>;
  #sequence = 0;
  #revision = 0;
  #generation = 0;
  #frame?: Uint8Array;
  #report?: string;
  #active?: () => void;
  #starting = false;
  #ready = Promise.resolve();

  ready() {
    return this.#ready;
  }

  // Consumers share one verified deployment without gaining mutable access to its metadata.
  get manifest() {
    if (!this.#starting && this.#instances.size === 2) return JSON.parse(this.#runtime!.json);
  }

  get manifestText() {
    return this.#runtime!.json;
  }

  get committed() {
    return { report: this.#report, frame: this.#frame?.slice(), generation: this.#generation };
  }

  async #start(role: Role) {
    const release = this.#runtime!;
    const worker = new Worker(release.url, { type: "module", name: role });
    const instance = { worker, workerId: ++this.#sequence };
    this.#instances.set(role, instance);
    let timer: number | undefined;
    try {
      await new Promise<void>((resolve, reject) => {
        timer = window.setTimeout(() => reject(Error("startup timeout")), deadline);
        worker.onerror = () => reject(Error("Worker startup"));
        worker.onmessage = ({ data }) => {
          if (data.error || data.build !== pin.id || data.protocol !== protocol || data.role !== role ||
              data.workerSource !== pin.workerSource || data.glueSource !== pin.glueSource) {
            reject(Error(data.error ?? "mixed handshake"));
          } else resolve();
        };
        const bytes = release.bytes.slice(0);
        worker.postMessage({ op: "init", role, bytes }, [bytes]);
      });
    } catch (error) {
      worker.terminate();
      this.#instances.delete(role);
      throw error;
    } finally {
      clearTimeout(timer);
      worker.onmessage = worker.onerror = null;
    }
  }

  async start() {
    if (this.#active || this.#starting) throw Error("busy");
    this.#starting = true;
    const stop = () => {
      for (const { worker } of this.#instances.values()) worker.terminate();
      this.#instances.clear();
    };
    stop();
    try {
      this.#runtime = await runtime();
      await this.#start("build");
      await this.#start("execution");
      this.#ready = Promise.resolve();
    } catch (error) {
      stop();
      throw error;
    } finally {
      this.#starting = false;
    }
  }

  #listeners = new Set<() => void>();

  onReplacement(listener: () => void) {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }

  get version() {
    return this.#revision + ":" + this.#generation;
  }

  load(frame: Uint8Array) {
    unpack(frame);
    this.#replace(frame);
  }

  unload() {
    this.#replace(undefined);
  }

  #replace(frame?: Uint8Array) {
    if (this.#starting || this.#instances.size !== 2) throw Error("unavailable");
    this.cancel();
    this.#frame = frame?.slice();
    this.#report = undefined;
    this.#revision++;
    this.#generation = 0;
    for (const notify of this.#listeners) notify();
  }

  cancel() {
    this.#active?.();
  }

  async submit(operation: Operation, approve?: Approval): Promise<string> {
    return this.#request(operation, approve);
  }

  // Draft operations never publish a controller frame or report.
  draft(frame: Uint8Array, operation: Operation, approve: Approval) {
    return this.#request(operation, approve, frame);
  }

  async admit(candidate: Uint8Array) {
    unpack(candidate);
    return await this.#request("run", undefined, candidate, true) === "admitted";
  }

  async #request(operation: Operation, approve?: Approval, candidate?: Uint8Array, admission = false): Promise<string> {
    if (this.#active || this.#starting) throw Error("busy");
    const source = candidate ?? this.#frame;
    if (!source || this.#instances.size !== 2) throw Error("unavailable");
    if (!["check", "run", "preview"].includes(operation)) throw Error("malformed_protocol");
    const role = operation === "check" ? "build" : "execution";
    const instance = this.#instances.get(role)!;
    const { worker, workerId } = instance;
    const ids = { workerId, id: ++this.#sequence, revision: this.#revision, fileGeneration: this.#generation };
    const frame = admission ? source.slice() : snapshot(source, operation === "preview", []);
    return new Promise((resolve, reject) => {
      let accepting = false;
      const timer = setTimeout(() => interrupt(Error("timeout")), deadline);
      const current = () => this.#instances.get(role) === instance && this.#active === cancel &&
        this.#revision === ids.revision && this.#generation === ids.fileGeneration;
      const finish = () => {
        clearTimeout(timer);
        worker.onmessage = worker.onerror = worker.onmessageerror = null;
        this.#active = undefined;
      };
      // A successful Inspect retains an executable ticket in the Worker. Terminate
      // that instance even on refusal, and fence the next request on its handshake.
      const retire = (error?: Error, verdict = "") => {
        if (!current()) return;
        finish();
        worker.terminate();
        this.#instances.delete(role);
        this.#starting = true;
        this.#ready = this.#start(role).finally(() => { this.#starting = false; });
        this.#ready.then(() => error ? reject(error) : resolve(verdict), reject);
      };
      const interrupt = (error: Error) => retire(error);
      const cancel = () => interrupt(Error("cancelled"));
      this.#active = cancel;
      worker.onerror = worker.onmessageerror = () => interrupt(Error("Worker failed"));
      worker.onmessage = async ({ data }) => {
        if (!current() || Object.entries(ids).some(([key, value]) => data?.[key] !== value)) return;
        try {
          if (data.error) throw Error(data.error);
          if (data.ticket && data.scope && !accepting && role === "execution") {
            if (admission) return retire(undefined, "admitted");
            accepting = true;
            if (!approve || !await approve(data.scope)) return cancel();
            if (current()) worker.postMessage({ ...ids, op: "accept", ticket: data.ticket });
            return;
          }
          if (!data.report || typeof data.report !== "string" || !Array.isArray(data.changes)) throw Error("bad reply");
          if (data.report === limit) throw Error(limit);
          if (admission) return retire(undefined, "refused");
          if (data.changes.length) {
            if (candidate || !accepting || operation !== "run") throw Error("unexpected changes");
            this.#frame = snapshot(this.#frame!, false, data.changes);
            this.#generation++;
            for (const notify of this.#listeners) notify();
          }
          if (!candidate) this.#report = data.report;
          finish();
          resolve(data.report);
        } catch (error) {
          interrupt(error instanceof Error ? error : Error("Worker failed"));
        }
      };
      try {
        worker.postMessage({ ...ids, op: role === "build" ? "check" : "inspect", frame }, [frame.buffer]);
      } catch {
        interrupt(Error("Worker transfer failed"));
      }
    });
  }
}

const controller = new Controller();
Object.defineProperty(window, "velme", { value: controller });
const status = document.querySelector("#status")!;
controller.start().then(
  () => {
    status.textContent = "Ready";
    document.querySelector<HTMLElement>("#startup")!.hidden = true;
    mount(App, { target: document.querySelector("#app")!, props: { controller, asset, sha256 } });
  },
  () => { status.textContent = "Unable to start the playground."; },
);
