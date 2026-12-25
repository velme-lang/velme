import { sharedBinding } from "./binding";
import { mayGrant } from "./grant";
import { settingsAdapter, type Host } from "./adapter";
import { StateHost } from "./stage1";
import { mount } from "svelte";
import App from "./App.svelte";
import {
  DEFAULT_BUILD_LIMITS,
  ProviderHost,
  parseDecimalU64,
  type BuildLimits,
  type DisclosureView,
  type SafeSummary,
  type TupleEntry,
} from "./provider";
import type { Drafted, host } from "./host";
import type { Draft, From, WeakCheck } from "./draft";
import type { Problem } from "./state";
import "./shell.css";

declare const __VELME__: {
  id: string; worker: string; glue: string; workerSource: string; glueSource: string;
  stateWorker: string; stateWorkerSource: string; stateTable: string;
  shellWorker: string; shellWorkerSource: string; shellTable: string;
};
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
type Instance = { worker: Worker; workerId: number; workerIdStr: string };
type Approval = (scope: Readonly<Record<string, unknown>>) => boolean | Promise<boolean>;

export type BuildOptions = {
  tuple: string;
  revision: string;
  serial?: string;
  limits?: Partial<BuildLimits>;
};

/** A check a candidate broke (R-WEB-21); `inputs` and `result` are JSON text, so numbers keep every digit. */
export type FailedCheck = { goal: string; check: number; inputs: string; result: string; generated: boolean };

export type BuildResult = {
  status: "ok" | "failed";
  lock: string | null;
  artifacts: [string, string][];
  /** `weak_checks` is absent for a goal whose checks weren't looked at (R-CLI-41). */
  goals: { goal: string; status: string; source: string | null; failed_check?: FailedCheck; weak_checks?: WeakCheck[] }[];
  diagnostics: Problem[];
  summary: { calls: number; lock_hits: number; store_hits: number; synthesized: number };
};

export type BuildSession = {
  disclosure: DisclosureView;
  goals: string[];
  requestText: string;
  requestBytes: number;
  cached: boolean;
  /** Run the disclosed build on a grant the user's click minted (D-310); without one it is refused. */
  approve(grant?: Grant): Promise<BuildResult>;
  cancel(): void;
};
/** A single-use proof that the user asked (D-310), minted by `Controller.grant()` only during user activation. */
export type Grant = { readonly grant: true };

export type PastePromptView = {
  session: string;
  exchange: string;
  revision: string;
  lock_generation: string;
  goal: string;
  key: string;
  attempt: number;
  goal_index: number;
  goal_total: number;
  verified_goals: string[];
  goals_in_scope: string[];
  prompt_text: string;
  prompt_bytes: number;
  feedback: string;
  failed_check?: FailedCheck;
  data: string;
  notice: string;
  max_reply_bytes: number;
};

export type PasteSubmissionPayload = {
  session: string;
  exchange: string;
  revision: string;
  lock_generation: string;
  goal: string;
  key: string;
  attempt: number;
};

export type PasteStepResult =
  | { kind: "prompt"; prompt: PastePromptView }
  | { kind: "done"; result: BuildResult };

export type PasteSession = {
  readonly prompt: PastePromptView;
  submit(replyText: string, override?: Partial<PasteSubmissionPayload>): Promise<PasteStepResult>;
  cancel(): void;
};

async function asset(path: string, cap: number, signal?: AbortSignal) {
  const timeout = AbortSignal.timeout(deadline);
  const response = await fetch("/" + path, {
    signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
    redirect: "error", credentials: "omit", referrerPolicy: "no-referrer",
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
      // The explicit Worker entry set (D-305): each role's entry is fixed by the release.
      manifest.workers?.build !== "worker.mjs" || manifest.workers?.execution !== "worker.mjs" ||
      manifest.workers?.state !== "state-worker.mjs" || Object.keys(manifest.workers).some(role => !["state", "execution", "build", "shell"].includes(role)) ||
      hashes["state-worker.mjs"] !== pin.stateWorker || hashes["state-table.json"] !== pin.stateTable ||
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
      (seen.has("questions") && ![1, 2, 3].includes(header?.questions)) ||
      seen.size !== 13 + Number(seen.has("lock_path")) + Number(seen.has("questions")) || header?.protocol !== protocol || header.build !== pin.id ||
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

function snapshot(frame: Uint8Array, preview: boolean, changes: [string, string][], load_only?: boolean) {
  const { header, project, files, fixtures } = unpack(frame);
  for (const [name, text] of changes) files.set(name, text);
  if (files.size > 1000) throw Error(limit);
  const first = encoder.encode(JSON.stringify({ ...header, load_only, preview, trace: !preview && header.trace, files: files.size }));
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

type BuildHook = {
  onDisclose?: (disclosure: DisclosureView) => void;
  onTerminal?: (code: string) => void;
  onMalformed?: (reason: string) => void;
  getRevision?: () => string;
};

function buildKey(build: readonly [string, string]): string {
  return build[0] + ":" + build[1];
}

export class Controller {
  #instances = new Map<Role, Instance>();
  #runtime?: Awaited<ReturnType<typeof runtime>>;
  #state?: StateHost;
  #abandonGestures?: () => void;
  #shell?: ReturnType<typeof settingsAdapter>;
  #sequence = 0;
  #workerSeq = 0n;
  #pasteOpSeq = 0n;
  #revision = 0;
  #generation = 0;
  #frame?: Uint8Array;
  #report?: string;
  #active?: () => void;
  #starting = false;
  #ready = Promise.resolve();
  #provider = new ProviderHost();
  #boundWorker?: Instance;
  #buildHook: BuildHook = {};
  #keyListeners = new Set<() => void>();
  #portFence: Promise<void> = Promise.resolve();
  #resolvePortIdle?: () => void;
  #buildReplyFence: Promise<void> = Promise.resolve();
  #abandonedBuild?: { resolve: () => void; revokedBuild?: string };
  #orphanBuilds = new Set<string>();
  #grants = new WeakSet<Grant>();
  /** The page's drafting (R-WEB-19), here for the browser gates (D-310). It does nothing the page's own controls don't. */
  drafts?: ReturnType<typeof host>["drafts"] & { start(from: From): Promise<Drafted | { status: "leaving" }>; readonly current?: Draft };

  ready() {
    return this.#ready;
  }

  /**
   * D-310: mint a single-use grant if the page has user activation now, else nothing. The click path calls this
   * synchronously when the user asks, and the queued Build approval or paste start spends it however long it waited.
   * D-312: where `navigator.userActivation` does not exist, the trusted click or keyboard activation event the handler
   * passes synchronously stands in for it; where the API exists it alone decides and the event is ignored.
   */
  grant(event?: Event): Grant | undefined {
    if (!mayGrant(navigator.userActivation, event)) return undefined;
    const grant: Grant = Object.freeze({ grant: true });
    this.#grants.add(grant);
    return grant;
  }

  #spend(grant: Grant | undefined) {
    return grant !== undefined && this.#grants.delete(grant);
  }

  // Consumers share one verified deployment without gaining mutable access to its metadata.
  get manifest() {
    if (!this.#starting && this.#instances.size === 2) return JSON.parse(this.#runtime!.json);
  }

  get manifestText() {
    return this.#runtime!.json;
  }

  /** The Stage 1 binding over this verified release (D-305), made on first use (bundled in this chunk, D-309). */
  async stateHost() {
    const made = await sharedBinding(this.#state, this.#starting || !this.#runtime, async () => {
      return new StateHost(JSON.parse(this.#runtime!.json), this.#runtime!.bytes, pin, asset, sha256);
    });
    return this.#state ??= made;
  }

  get shell() {
    const shell = this.#shell;
    return shell && {
      layout: shell.layout, panel: shell.panel, selection: shell.selection,
      change: shell.change, subscribe: shell.subscribe, submit: shell.submit,
      reset: () => { this.#abandonGestures?.(); shell.reset(); },
      get status() { return shell.diagnostics; },
    };
  }

  startShell(host: Host, notice: (message: string) => void, abandonGestures: () => void) {
    this.#abandonGestures = abandonGestures;
    const release = { manifest: JSON.parse(this.#runtime!.json), wasm: this.#runtime!.bytes, pin, asset, digest: sha256 };
    this.#shell ??= settingsAdapter(release, host, notice);
    this.#shell.start();
  }

  get committed() {
    return { report: this.#report, frame: this.#frame?.slice(), generation: this.#generation };
  }

  get enabledTuples(): readonly TupleEntry[] {
    return this.#provider.enabledTuples;
  }

  get hasKey(): boolean {
    return this.#provider.hasKey;
  }

  get keyGeneration(): string {
    return this.#provider.keyGeneration;
  }

  get summaries(): readonly SafeSummary[] {
    return this.#provider.summaries;
  }

  get portOpen(): boolean {
    return this.#boundWorker !== undefined;
  }

  setKey(key: string) {
    if (this.#provider.setKey(key)) this.#armPortFence();
    for (const notify of this.#keyListeners) notify();
  }

  forgetKey() {
    if (this.#provider.forgetKey()) this.#armPortFence();
    for (const notify of this.#keyListeners) notify();
  }

  #armPortFence() {
    if (!this.#boundWorker || this.#resolvePortIdle) return;
    this.#portFence = new Promise<void>(resolve => {
      const timer = window.setTimeout(() => {
        if (this.#resolvePortIdle === done) this.#resolvePortIdle = undefined;
        resolve();
      }, 200);
      const done = () => {
        clearTimeout(timer);
        if (this.#resolvePortIdle === done) this.#resolvePortIdle = undefined;
        resolve();
      };
      this.#resolvePortIdle = done;
    });
  }

  #armAbandonedBuildReply() {
    if (!this.#boundWorker || this.#abandonedBuild) return;
    this.#buildReplyFence = new Promise<void>(resolve => {
      const entry: { resolve: () => void; revokedBuild?: string } = { resolve: () => {} };
      const timer = window.setTimeout(() => entry.resolve(), deadline);
      entry.resolve = () => {
        clearTimeout(timer);
        if (this.#abandonedBuild === entry) this.#abandonedBuild = undefined;
        resolve();
      };
      this.#abandonedBuild = entry;
    });
  }

  #retireBuildWorker(instance: Instance) {
    if (this.#instances.get("build") !== instance) return;
    this.#provider.invalidate();
    instance.worker.terminate();
    this.#instances.delete("build");
    this.#boundWorker = undefined;
    this.#orphanBuilds.clear();
    this.#abandonedBuild?.resolve();
    this.#buildReplyFence = Promise.resolve();
    this.#resolvePortIdle?.();
    this.#portFence = Promise.resolve();
    this.#provider.detach();
    this.#starting = true;
    this.#ready = this.#start("build").finally(() => { this.#starting = false; });
  }

  #invalidateWithFence() {
    if (this.#provider.invalidate()) this.#armPortFence();
  }

  onKeyChange(listener: () => void) {
    this.#keyListeners.add(listener);
    return () => this.#keyListeners.delete(listener);
  }

  dispose(persisted = false) {
    this.#state?.terminate();
    // Revoke the provider grant before aborting any outstanding shell assets.
    this.#provider.dispose();
    this.#abandonGestures?.();
    if (persisted) this.#shell?.reset();
    else this.#shell?.dispose();
    this.#boundWorker = undefined;
    this.cancel();
    for (const notify of this.#keyListeners) notify();
  }

  async #start(role: Role) {
    const release = this.#runtime!;
    const worker = new Worker(release.url, { type: "module", name: role });
    const workerId = ++this.#sequence;
    this.#workerSeq += 1n;
    const instance: Instance = { worker, workerId, workerIdStr: this.#workerSeq.toString() };
    if (role === "build") {
      this.#boundWorker = undefined;
      this.#orphanBuilds.clear();
      this.#abandonedBuild?.resolve();
      this.#buildReplyFence = Promise.resolve();
      this.#resolvePortIdle?.();
      this.#portFence = Promise.resolve();
      this.#provider.detach();
    }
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
      this.#boundWorker = undefined;
      this.#provider.detach();
      for (const { worker } of this.#instances.values()) worker.terminate();
      this.#instances.clear();
    };
    stop();
    try {
      this.#runtime = await runtime();
      this.#provider.configure(JSON.parse(this.#runtime.json));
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

  async admit(candidate: Uint8Array, imported = false) {
    unpack(candidate);
    return await this.#request("run", undefined, candidate, imported ? "import" : "gallery") === "admitted";
  }

  async #ensureProviderPort(instance: Instance): Promise<void> {
    if (this.#boundWorker === instance) return;
    const { worker, workerIdStr } = instance;
    const channel = new MessageChannel();
    const waitMsg = (op: string) => new Promise<void>((resolve, reject) => {
      const timer = window.setTimeout(() => reject(Error("timeout")), deadline);
      const cleanup = () => {
        clearTimeout(timer);
        worker.onmessage = worker.onerror = worker.onmessageerror = null;
      };
      worker.onerror = worker.onmessageerror = () => { cleanup(); reject(Error("Worker failed")); };
      worker.onmessage = ({ data }) => {
        if (data?.op !== op) return;
        cleanup();
        if (data.error || !data.ok) reject(Error(data.error ?? "malformed_protocol"));
        else resolve();
      };
    });
    const attached = waitMsg("port_attached");
    worker.postMessage({ op: "attach_port", port: channel.port2 }, [channel.port2]);
    await attached;
    this.#provider.attach(channel.port1, {
      onDisclose: d => {
        const key = buildKey(d.build);
        if (this.#orphanBuilds.delete(key) || !this.#buildHook.onDisclose) {
          if (this.#abandonedBuild) this.#abandonedBuild.revokedBuild = key;
          this.#invalidateWithFence();
          return;
        }
        this.#buildHook.onDisclose(d);
      },
      onTerminal: (_build, _abort, code) => this.#buildHook.onTerminal?.(code),
      onMalformed: reason => this.#buildHook.onMalformed?.(reason),
      getRevision: () => this.#buildHook.getRevision ? this.#buildHook.getRevision() : BigInt(this.#revision).toString(),
    });
    worker.addEventListener("message", ({ data }) => {
      if (typeof data?.summaries === "string") this.#provider.updateSummaries(data.summaries);
      if (data?.op === "port_idle") this.#resolvePortIdle?.();
      if (this.#abandonedBuild &&
          (data?.op === "build_disclosed" || data?.op === "build_done" || data?.op === "build_error")) {
        const abandoned = this.#abandonedBuild;
        abandoned.resolve();
        if (data.op === "build_disclosed" && Array.isArray(data.build) && data.build.length === 2) {
          const key = buildKey(data.build);
          if (abandoned.revokedBuild !== key) {
            this.#orphanBuilds.add(key);
            this.#armPortFence();
          }
        }
      }
    });
    const bound = waitMsg("port_bound");
    this.#provider.sendBind(pin.id, workerIdStr);
    await bound;
    this.#boundWorker = instance;
  }

  async beginBuild(
    frame: Uint8Array,
    options: BuildOptions,
    getRevision?: () => string,
  ): Promise<BuildSession | { refused: BuildResult }> {
    if (this.#active || this.#starting) throw Error("busy");
    if (this.#instances.size !== 2) throw Error("unavailable");
    if (!this.#provider.enabledTuples.some(t => t.id === options.tuple)) throw Error("unavailable");
    if (parseDecimalU64(options.revision) === undefined) throw Error("malformed_protocol");
    if (options.serial !== undefined && parseDecimalU64(options.serial) === undefined) throw Error("malformed_protocol");
    unpack(frame);

    const instance = this.#instances.get("build")!;
    const { worker } = instance;
    let settled = false;
    let cancelledEarly = false;
    let cancelSession: () => void = () => { cancelledEarly = true; };
    const abortActive = () => cancelSession();
    this.#active = abortActive;

    const releaseSlot = () => {
      if (this.#active === abortActive) this.#active = undefined;
      this.#buildHook = {};
    };

    try {
      await this.#ensureProviderPort(instance);
      await this.#buildReplyFence;
      await this.#portFence;
      if (cancelledEarly || this.#active !== abortActive || this.#instances.get("build") !== instance) {
        throw Error("cancelled");
      }

      const lim = options.limits ?? {};
      const clamp = (v: number | undefined, def: number) =>
        v === undefined ? def : Math.max(0, Math.min(def, Math.floor(v)));
      const settings: Record<string, unknown> = {
        revision: options.revision,
        key_generation: this.#provider.keyGeneration,
        tuple: options.tuple,
        output_tokens: clamp(lim.output_tokens, DEFAULT_BUILD_LIMITS.output_tokens),
        reply_bytes: clamp(lim.reply_bytes, DEFAULT_BUILD_LIMITS.reply_bytes),
        request_bytes: clamp(lim.request_bytes, DEFAULT_BUILD_LIMITS.request_bytes),
        attempts: clamp(lim.attempts, DEFAULT_BUILD_LIMITS.attempts),
        attempt_ms: clamp(lim.attempt_ms, DEFAULT_BUILD_LIMITS.attempt_ms),
        build_ms: clamp(lim.build_ms, DEFAULT_BUILD_LIMITS.build_ms),
        max_calls_per_build: clamp(lim.max_calls_per_build, DEFAULT_BUILD_LIMITS.max_calls_per_build),
      };
      if (options.serial !== undefined) settings.serial = options.serial;

      const copy = frame.slice();
      type DisclosedMeta = {
        build?: readonly [string, string];
        goals: string[];
        requestText: string;
        requestBytes: number;
        cached: boolean;
      };
      const disclosed = await new Promise<
        { kind: "disclosed"; disclosure: DisclosureView; meta: DisclosedMeta } | { kind: "refused"; result: BuildResult }
      >((resolve, reject) => {
        let portDisclosure: DisclosureView | undefined;
        let controlMeta: DisclosedMeta | undefined;
        let controlSettled = false;
        const timer = window.setTimeout(() => fail(Error("timeout"), true), deadline);
        const done = () => {
          settled = true;
          clearTimeout(timer);
          worker.onmessage = worker.onerror = worker.onmessageerror = null;
        };
        const fail = (error: Error, retireWorker = false) => {
          if (settled) return;
          done();
          if (retireWorker) {
            this.#retireBuildWorker(instance);
            releaseSlot();
            this.#ready.then(() => reject(error), reject);
            return;
          }
          if (portDisclosure) {
            this.#invalidateWithFence();
            if (!controlSettled) {
              this.#armAbandonedBuildReply();
              if (this.#abandonedBuild) this.#abandonedBuild.revokedBuild = buildKey(portDisclosure.build);
            }
          } else if (controlMeta?.build) {
            this.#orphanBuilds.add(buildKey(controlMeta.build));
            this.#armPortFence();
          } else if (!controlSettled) {
            this.#armAbandonedBuildReply();
          }
          releaseSlot();
          reject(error);
        };
        const maybeReady = () => {
          if (settled || !portDisclosure || !controlMeta) return;
          if (controlMeta.build && buildKey(portDisclosure.build) !== buildKey(controlMeta.build)) {
            fail(Error("malformed_protocol"));
            return;
          }
          done();
          resolve({ kind: "disclosed", disclosure: portDisclosure, meta: controlMeta });
        };
        cancelSession = () => fail(Error("cancelled"));
        this.#buildHook = {
          getRevision: getRevision ?? (() => options.revision),
          onDisclose: d => { portDisclosure = d; maybeReady(); },
          onTerminal: code => fail(Error(code)),
          onMalformed: reason => fail(Error(reason)),
        };
        worker.onerror = worker.onmessageerror = () => fail(Error("Worker failed"), true);
        worker.onmessage = ({ data }) => {
          if (typeof data?.summaries === "string") this.#provider.updateSummaries(data.summaries);
          if (data?.op === "build_disclosed") {
            controlSettled = true;
            controlMeta = {
              build: Array.isArray(data.build) && data.build.length === 2 ? data.build : undefined,
              goals: Array.isArray(data.goals) ? data.goals : [],
              requestText: typeof data.requestText === "string" ? data.requestText : "",
              requestBytes: typeof data.requestBytes === "number" ? data.requestBytes : 0,
              cached: !!data.cached,
            };
            maybeReady();
          } else if (data?.op === "build_done") {
            controlSettled = true;
            done();
            this.#provider.finishBuild();
            releaseSlot();
            resolve({ kind: "refused", result: JSON.parse(data.result) });
          } else if (data?.op === "build_error") {
            controlSettled = true;
            const code = data.error ?? "malformed_protocol";
            fail(Error(code), code === "linear memory limit");
          }
        };
        worker.postMessage({ op: "build", settings: JSON.stringify(settings), frame: copy }, [copy.buffer]);
      });

      if (disclosed.kind === "refused") return { refused: disclosed.result };

      const { disclosure, meta } = disclosed;
      let approved = false;
      let finished = false;
      let rejectApproval: ((error: Error) => void) | undefined;

      const cancelBuild = () => {
        if (finished) return;
        finished = true;
        this.#invalidateWithFence();
        worker.onmessage = worker.onerror = worker.onmessageerror = null;
        releaseSlot();
        rejectApproval?.(Error("cancelled"));
      };
      cancelSession = cancelBuild;

      const approve = (grant?: Grant) => {
        if (finished || approved || this.#active !== abortActive) return Promise.reject(Error("stale_handle"));
        // D-310: consent needs the grant of a user gesture here, not only in the UI. A refusal rejects with
        // user_activation and the host then ends the build as cancelled; no caller retries this handle.
        if (!this.#spend(grant)) return Promise.reject(Error("user_activation"));
        approved = true;
        return new Promise<BuildResult>((resolve, reject) => {
          rejectApproval = reject;
          const fallbackTimer = window.setTimeout(() => {
            if (finished) return;
            finished = true;
            this.#retireBuildWorker(instance);
            releaseSlot();
            this.#ready.then(() => reject(Error("watchdog_stop")), reject);
          }, disclosure.build_ms + 5_000);

          const settle = (err?: Error, value?: BuildResult) => {
            if (finished) return;
            finished = true;
            clearTimeout(fallbackTimer);
            worker.onmessage = worker.onerror = worker.onmessageerror = null;
            if (err) this.#invalidateWithFence();
            else this.#provider.finishBuild();
            releaseSlot();
            if (err) reject(err);
            else resolve(value!);
          };

          this.#buildHook = {
            getRevision: getRevision ?? (() => options.revision),
            onTerminal: code => {
              // Allow synchronous build_summaries frame right behind terminal before detaching.
              const finishTerminal = () => settle(Error(code));
              window.setTimeout(finishTerminal, 15);
            },
            onMalformed: reason => settle(Error(reason)),
          };
          worker.onerror = worker.onmessageerror = () => settle(Error("Worker failed"));
          worker.onmessage = ({ data }) => {
            if (typeof data?.summaries === "string") this.#provider.updateSummaries(data.summaries);
            if (data?.op === "build_done") {
              settle(undefined, JSON.parse(data.result));
            } else if (data?.op === "build_error") {
              settle(Error(data.error ?? "malformed_protocol"));
            }
          };

          try {
            this.#provider.approve(disclosure);
          } catch (error) {
            settle(error instanceof Error ? error : Error("stale_handle"));
          }
        });
      };

      return {
        disclosure,
        goals: meta.goals,
        requestText: meta.requestText,
        requestBytes: meta.requestBytes,
        cached: meta.cached,
        approve,
        cancel: cancelBuild,
      };
    } catch (error) {
      this.#provider.invalidate();
      releaseSlot();
      throw error;
    }
  }

  // Port-free manual paste build over the build Worker's release-internal control messages (D-304).
  // Never opens the velme-web/1 provider port, touches a key, or invokes Fetch.
  async beginPaste(
    frame: Uint8Array,
    options: { revision: string; lockGeneration: string },
    grant?: Grant,
  ): Promise<PasteSession | { done: BuildResult } | { refused: BuildResult }> {
    // D-310: a paste session starts only on the grant of a user gesture, whoever calls it.
    if (!this.#spend(grant)) throw Error("user_activation");
    if (this.#active || this.#starting) throw Error("busy");
    if (this.#instances.size !== 2) throw Error("unavailable");
    if (parseDecimalU64(options.revision) === undefined || parseDecimalU64(options.lockGeneration) === undefined) {
      throw Error("malformed_protocol");
    }
    unpack(frame);

    const instance = this.#instances.get("build")!;
    const { worker } = instance;
    let cancelledEarly = false;
    let pasteBeginSent = false;
    let abortInFlight: ((err: Error) => void) | undefined;
    const nextOpId = () => {
      this.#pasteOpSeq += 1n;
      return this.#pasteOpSeq.toString();
    };
    let cancelSession: () => void = () => {
      cancelledEarly = true;
      abortInFlight?.(Error("cancelled"));
      if (pasteBeginSent && this.#instances.get("build") === instance) {
        worker.postMessage({ op: "paste_cancel", opId: nextOpId() });
      }
      releaseSlot();
    };
    const abortActive = () => cancelSession();
    this.#active = abortActive;
    const releaseSlot = () => {
      if (this.#active === abortActive) this.#active = undefined;
    };

    try {
      await this.#buildReplyFence;
      await this.#portFence;
      if (cancelledEarly || this.#active !== abortActive || this.#instances.get("build") !== instance) {
        throw Error("cancelled");
      }

      const sendControl = (msg: Record<string, unknown>, transfer: Transferable[] = []) => {
        const opId = nextOpId();
        return new Promise<{ status: string; prompt?: PastePromptView; result?: string }>((resolve, reject) => {
          let settled = false;
          const done = () => {
            settled = true;
            clearTimeout(timer);
            if (abortInFlight === cancelInFlight) abortInFlight = undefined;
            if (this.#active === abortActive && this.#instances.get("build") === instance) {
              worker.onmessage = worker.onerror = worker.onmessageerror = null;
            }
          };
          const cancelInFlight = (error: Error) => {
            if (settled) return;
            done();
            reject(error);
          };
          abortInFlight = cancelInFlight;
          const fail = (error: Error, retireWorker = false) => {
            if (settled) return;
            done();
            if (retireWorker && this.#active === abortActive && this.#instances.get("build") === instance) {
              this.#retireBuildWorker(instance);
              releaseSlot();
              this.#ready.then(() => reject(error), reject);
              return;
            }
            reject(error);
          };
          const timer = window.setTimeout(() => {
            if (settled || this.#active !== abortActive || this.#instances.get("build") !== instance) return;
            fail(Error("timeout"), true);
          }, deadline);
          worker.onerror = worker.onmessageerror = () => fail(Error("Worker failed"), true);
          worker.onmessage = ({ data }) => {
            if (data?.opId !== opId) return;
            if (data.op === "paste_reply") {
              done();
              resolve({ status: data.status, prompt: data.prompt ?? undefined, result: data.result ?? undefined });
            } else if (data.op === "paste_error") {
              const code = data.error ?? "malformed_protocol";
              fail(Error(code), code === "linear memory limit");
            }
          };
          worker.postMessage({ ...msg, opId }, transfer);
        });
      };

      const copy = frame.slice();
      const settings = JSON.stringify({
        mode: "paste",
        revision: options.revision,
        lock_generation: options.lockGeneration,
      });
      pasteBeginSent = true;
      const started = await sendControl({ op: "paste_begin", settings, frame: copy }, [copy.buffer]);
      if (cancelledEarly || this.#active !== abortActive || this.#instances.get("build") !== instance) {
        worker.postMessage({ op: "paste_cancel", opId: nextOpId(), session: started.prompt?.session });
        throw Error("cancelled");
      }
      if (started.status === "refused" && started.result) {
        releaseSlot();
        return { refused: JSON.parse(started.result) };
      }
      if (started.status === "done" && started.result) {
        releaseSlot();
        return { done: JSON.parse(started.result) };
      }
      if (started.status !== "prompt" || !started.prompt) {
        throw Error("malformed_protocol");
      }

      let currentPrompt: PastePromptView = started.prompt;
      let finished = false;
      let submitting = false;

      const cancelPaste = () => {
        if (finished) return;
        finished = true;
        abortInFlight?.(Error("cancelled"));
        if (this.#instances.get("build") === instance) {
          worker.onmessage = worker.onerror = worker.onmessageerror = null;
          worker.postMessage({ op: "paste_cancel", opId: nextOpId(), session: currentPrompt.session });
        }
        releaseSlot();
      };
      cancelSession = cancelPaste;

      const submit = async (
        replyText: string,
        override?: Partial<PasteSubmissionPayload>,
      ): Promise<PasteStepResult> => {
        if (finished || submitting || this.#active !== abortActive || this.#instances.get("build") !== instance) {
          throw Error("stale_handle");
        }
        const replyBytes = encoder.encode(replyText);
        if (replyBytes.byteLength > currentPrompt.max_reply_bytes) {
          throw Error("reply_too_large");
        }
        submitting = true;
        const submission: PasteSubmissionPayload = {
          session: override?.session ?? currentPrompt.session,
          exchange: override?.exchange ?? currentPrompt.exchange,
          revision: override?.revision ?? currentPrompt.revision,
          lock_generation: override?.lock_generation ?? currentPrompt.lock_generation,
          goal: override?.goal ?? currentPrompt.goal,
          key: override?.key ?? currentPrompt.key,
          attempt: override?.attempt ?? currentPrompt.attempt,
        };
        try {
          const step = await sendControl(
            { op: "paste_submit", submission: JSON.stringify(submission), reply: replyBytes },
            [replyBytes.buffer],
          );
          if (finished || this.#active !== abortActive) throw Error("cancelled");
          if (step.status === "prompt" && step.prompt) {
            currentPrompt = step.prompt;
            return { kind: "prompt", prompt: currentPrompt };
          }
          if (step.status === "done" && step.result) {
            finished = true;
            releaseSlot();
            return { kind: "done", result: JSON.parse(step.result) };
          }
          throw Error("malformed_protocol");
        } catch (error) {
          const msg = error instanceof Error ? error.message : String(error);
          if (msg === "stale_handle") throw error;
          if (!finished) {
            finished = true;
            if (this.#instances.get("build") === instance) {
              worker.onmessage = worker.onerror = worker.onmessageerror = null;
              worker.postMessage({ op: "paste_cancel", opId: nextOpId(), session: currentPrompt.session });
            }
            releaseSlot();
          }
          throw error;
        } finally {
          submitting = false;
        }
      };

      return {
        get prompt() { return currentPrompt; },
        submit,
        cancel: cancelPaste,
      };
    } catch (error) {
      releaseSlot();
      throw error;
    }
  }

  #restart(role: Role, { worker }: Instance) {
    worker.terminate();
    this.#instances.delete(role);
    if (role === "build") {
      this.#boundWorker = undefined;
      this.#provider.detach();
    }
    this.#starting = true;
    return this.#ready = this.#start(role).finally(() => { this.#starting = false; });
  }

  /**
   * One drafting request to the execution Worker, JSON text both ways so a number keeps every digit (R-WEB-19). It has a
   * Check's slot, cancel and limits, sees no project, and publishes no frame or report.
   */
  async ask(request: string): Promise<string> {
    if (this.#active || this.#starting) throw Error("busy");
    const instance = this.#instances.get("execution");
    if (!instance || this.#instances.size !== 2) throw Error("unavailable");
    const frame = encoder.encode(request);
    if (frame.length > maxFrame) throw Error(limit);
    const { worker, workerId } = instance;
    const id = ++this.#sequence;
    return new Promise((resolve, reject) => {
      const finish = () => {
        clearTimeout(timer);
        worker.onmessage = worker.onerror = worker.onmessageerror = null;
        this.#active = undefined;
      };
      // Whatever stopped it may still hold the thread or have left its memory broken, so the Worker goes with it.
      const stop = (error: Error) => {
        if (this.#active !== cancel) return;
        finish();
        this.#restart("execution", instance).then(() => reject(error), reject);
      };
      const cancel = () => stop(Error("cancelled"));
      const timer = setTimeout(() => stop(Error("timeout")), deadline);
      this.#active = cancel;
      worker.onerror = worker.onmessageerror = () => stop(Error("Worker failed"));
      worker.onmessage = ({ data }) => {
        if (this.#active !== cancel || data?.workerId !== workerId || data.id !== id) return;
        if (typeof data.answer !== "string") return stop(Error(data.error ?? "malformed_protocol"));
        finish();
        resolve(data.answer);
      };
      try {
        worker.postMessage({ op: "draft", workerId, id, frame }, [frame.buffer]);
      } catch {
        stop(Error("Worker transfer failed"));
      }
    });
  }

  async #request(operation: Operation, approve?: Approval, candidate?: Uint8Array, admission?: "import" | "gallery"): Promise<string> {
    if (this.#active || this.#starting) throw Error("busy");
    const source = candidate ?? this.#frame;
    if (!source || this.#instances.size !== 2) throw Error("unavailable");
    if (!["check", "run", "preview"].includes(operation)) throw Error("malformed_protocol");
    const role = operation === "check" ? "build" : "execution";
    const instance = this.#instances.get(role)!;
    const { worker, workerId } = instance;
    const ids = { workerId, id: ++this.#sequence, revision: this.#revision, fileGeneration: this.#generation };
    const frame = admission === "gallery" ? source.slice() :
      snapshot(source, operation === "preview", [], admission === "import" || undefined);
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
        this.#restart(role, instance).then(() => error ? reject(error) : resolve(verdict), reject);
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
          if (admission) return retire(undefined, admission === "import" && data.report === "admitted" ? "admitted" : "refused");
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
// R-WEB-02, D-310: the browser gates' test surface over the production bytes. It grants nothing a page script could
// not reach through the UI: Build approval and paste start still need a grant minted during a user gesture.
Object.defineProperty(window, "velme", { value: controller });
window.addEventListener("pagehide", event => controller.dispose(event.persisted));
const status = document.querySelector("#status")!;
controller.start().then(
  () => {
    status.textContent = "Ready";
    document.querySelector<HTMLElement>("#startup")!.hidden = true;
    mount(App, { target: document.querySelector("#app")!, props: { controller, asset, sha256 } });
  },
  () => { status.textContent = "Unable to start the playground."; },
);
