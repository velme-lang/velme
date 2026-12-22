// D-327. Only this lane owns shell bytes and the shell Worker. The Stage 0 dispatcher never awaits a submission.
import type { ShellOutcome } from "./state.ts";
import { commitIntents, settingsPolicy } from "./intent-policy.ts";
import { frame, sections, yieldOnce, type Asset, type Digest } from "./stage1.ts";

const bindings = {
  set_theme: { field: "theme", goal: "SetTheme", values: ["system", "light", "dark"] },
  set_font: { field: "font", goal: "SetFont", values: ["monospace", "Menlo", "Courier"] },
  set_size: { field: "size", goal: "SetSize", values: ["16", "18", "20", "24"] },
} as const;
type Kind = keyof typeof bindings;
export type Change = { [K in Kind]: { kind: K; value: typeof bindings[K]["values"][number] } }[Kind];
export type Settings = { readonly [K in Kind as typeof bindings[K]["field"]]: typeof bindings[K]["values"][number] };
export type Outcome = "committed" | "refused" | "cancelled" | "superseded" | "disabled" | "overflow" | "failed";
type Fault = "worker" | "timeout" | "startup" | "handshake" | "startup_timeout";
type Entry = { change: Change; sequence: string; settle: (outcome: Outcome, code?: Fault | "refused_commit" | "refused_step") => void };
export type Release = {
  manifest: Record<string, any>; wasm: ArrayBuffer; asset: Asset; digest: Digest;
  pin: { id: string; glueSource: string; shellWorker: string; shellWorkerSource: string; shellTable: string };
};
type Attempt = { assets: AbortController; instance: string; deadline: number; timer: number; worker?: Worker; ready: boolean };
type Step = { entry: Entry; fence: string; timer: number };
export const initial = JSON.stringify({ font: "monospace", size: "16", theme: "system" });
const startup = 30_000;
const waiting = 8;
const watchdog = 100;
const unavailable = "Settings weren’t changed. Your previous settings are still active.";
const fallback = "The playground will use built-in settings controls until you reload.";
const payload = (value: string) => JSON.stringify({ value });

function valid(change: Change) {
  return change && Object.keys(change).length === 2 && Object.hasOwn(change, "kind") &&
    Object.hasOwn(change, "value") && typeof change.kind === "string" && Object.hasOwn(bindings, change.kind) &&
    (bindings[change.kind].values as readonly string[]).includes(change.value);
}

// The digest pins the entire closure. Independently match the release policy to the host's closed binding.
async function verifiedTable({ manifest, wasm, pin, asset, digest }: Release, signal: AbortSignal) {
  const base = "releases/" + pin.id + "/";
  const table = base + "shell-table-" + pin.shellTable + ".json";
  const worker = base + "shell-worker-" + pin.shellWorker + ".mjs";
  const hashes = manifest.sha256;
  if (manifest.release_id !== pin.id || manifest.shell_table !== "shell-table.json" ||
      manifest.workers?.shell !== "shell-worker.mjs" || hashes["shell-table.json"] !== pin.shellTable ||
      hashes[table] !== pin.shellTable || hashes["shell-worker.mjs"] !== pin.shellWorker ||
      hashes[worker] !== pin.shellWorker) throw Error("manifest");
  const [bytes, entry] = await Promise.all([asset(table, 1024 * 1024, signal), asset(worker, 64 * 1024, signal)]);
  if (await digest(bytes) !== pin.shellTable || await digest(entry) !== pin.shellWorker) throw Error("digest");
  const parsed = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  const record = parsed.demos[0];
  if (parsed.format !== "velme-shell-table/1" || parsed.release !== pin.id || parsed.demos.length !== 1 ||
      record.id !== "settings" || record.state !== "Settings" || record.initial !== initial ||
      record.intents.kinds.length || record.intents.targets.length || record.intents.max_per_step !== 0 ||
      record.caps.next_state_bytes !== 65536 || record.caps.list_items !== 1000 ||
      record.events.length !== Object.keys(bindings).length) throw Error("settings");
  for (const [index, [kind, binding]] of Object.entries(bindings).entries()) {
    const event = record.events[index];
    if (event.kind !== kind || event.goal !== binding.goal || event.payload !== "Change" ||
        JSON.stringify(event.payloads) !== JSON.stringify(binding.values.map(payload))) throw Error("binding");
  }
  return { url: "/" + worker, table: bytes, bytes: wasm.slice(0) };
}

export class ShellLane {
  #release: Release;
  #publish?: (bytes: string) => void;
  #record?: (entry: ShellOutcome) => void;
  #commit: (bytes: string, entry: ShellOutcome) => boolean;
  #notice: (message: string) => void;
  #attempt?: Attempt;
  #active?: Step;
  #queue: Entry[] = [];
  #bytes = initial;
  #epoch = 0n;
  #generation = 0n;
  #sequence = 0n;
  #instance = 0n;
  #failures = 0;
  #code = "";
  #busy = false;
  #disposed = false;

  constructor(release: Release, commit: (bytes: string, entry: ShellOutcome) => boolean, notice: (message: string) => void,
    publish?: (bytes: string) => void, logOutcome?: (entry: ShellOutcome) => void) {
    this.#record = entry => {
      try { logOutcome?.(entry); } catch { /* Logging must never interrupt settlement. */ }
    };
    this.#release = release;
    this.#commit = commit;
    this.#publish = publish;
    this.#notice = notice;
  }

  get status() {
    return { ready: !!this.#attempt?.ready, failures: this.#failures, disabled: this.#failures >= 3,
      code: this.#code, bytes: this.#bytes, generation: String(this.#generation), epoch: String(this.#epoch) };
  }

  start() {
    if (!this.#instance && !this.#disposed) this.#start();
  }

  #outcome(outcome: ShellOutcome["outcome"], sequence: string | null): ShellOutcome {
    const { id, shellTable } = this.#release.pin;
    return { record: "settings", sequence, outcome, program: { release: id, digest: shellTable } };
  }

  submit(change: Change) {
    let entry: Entry | undefined;
    const result = new Promise<Outcome>(resolve => {
      const settle: Entry["settle"] = (outcome, code) => {
        if (outcome !== "committed" && outcome !== "failed") {
          this.#record?.(this.#outcome(code ?? outcome, entry?.sequence ?? null));
        } else if (code) this.#record?.(this.#outcome(code, entry?.sequence ?? null));
        resolve(outcome);
      };
      if (this.#disposed) return settle("superseded");
      if (this.status.disabled) return settle("disabled");
      if (!valid(change)) return settle("refused");
      if (this.#queue.length >= waiting) {
        this.#busy = true;
        this.#notice("Settings are busy. Try again after the pending changes finish.");
        return settle("overflow");
      }
      entry = { change: { ...change }, sequence: String(++this.#sequence), settle };
      this.#queue.push(entry);
      this.#drain();
    });
    return { result, sequence: entry?.sequence ?? null, cancel: () => { if (entry) this.#cancel(entry); } };
  }

  #deferred?: (() => void)[];

  synchronize(bytes: string, fallbackCommit = false) {
    if (this.#deferred) {
      this.#deferred.push(() => this.synchronize(bytes, fallbackCommit));
      return;
    }
    if (this.#disposed || (!fallbackCommit && bytes === this.#bytes)) return;
    if (this.#active || this.#queue.length) this.reset();
    this.#bytes = bytes;
    this.#generation++;
    this.#publish?.(bytes);
  }

  reset() {
    if (this.#deferred) return void this.#deferred.push(() => this.reset());
    this.#epoch++;
    this.#retire("superseded");
    this.#flush();
    if (this.#busy && !this.#disposed) this.#showStatus();
  }

  dispose() {
    if (this.#deferred) return void this.#deferred.push(() => this.dispose());
    this.#disposed = true;
    this.reset();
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
      worker.onerror = worker.onmessageerror = () => {
        if (this.#attempt === attempt) this.#fault(attempt.ready ? "worker" : "startup");
      };
      worker.onmessage = ({ data }) => {
        if (this.#attempt !== attempt) return;
        if (attempt.ready) return this.#reply(data);
        if (performance.now() >= attempt.deadline) return this.#fault("startup_timeout");
        const { pin } = this.#release;
        if (data?.error || data?.role !== "shell" || data.protocol !== "velme-web/1" ||
            data.build !== pin.id || data.instance !== attempt.instance || data.shellTable !== pin.shellTable ||
            data.workerSource !== pin.shellWorkerSource || data.glueSource !== pin.glueSource) {
          return this.#fault("handshake");
        }
        clearTimeout(attempt.timer);
        attempt.ready = true;
        this.#drain();
      };
      worker.postMessage({ op: "init", bytes, table, instance: attempt.instance }, [bytes, table]);
    }).catch(() => { if (this.#attempt === attempt) this.#fault("startup"); });
  }

  #drain() {
    if (this.#deferred || this.#active || !this.#queue.length || this.#disposed) return;
    const attempt = this.#attempt;
    if (!attempt) return this.#start();
    if (!attempt.ready) return;
    const entry = this.#queue.shift()!;
    const ids = { release: this.#release.pin.id, instance: attempt.instance, epoch: String(this.#epoch),
      revision: "0", event: entry.sequence, generation: String(this.#generation) };
    const bytes = frame([JSON.stringify({ ...ids, demo: "settings", kind: entry.change.kind }),
      this.#bytes, payload(entry.change.value)]);
    const fence = JSON.stringify({ ...ids, record: "settings" }).slice(0, -1);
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
    try {
      if (data?.op !== "step" || !(data.reply instanceof Uint8Array) || data.reply.byteLength > 256 * 1024) {
        return this.#fault("worker");
      }
      parts = sections(data.reply);
    } catch { return this.#fault("worker"); }
    const [header, bytes, intents] = parts;
    // Only reset, retirement and commit can change the current fence. All three remove the outstanding step.
    if (!header?.startsWith(step.fence + ",")) return;
    clearTimeout(step.timer);
    const { change } = step.entry;
    const expected = { ...JSON.parse(this.#bytes), [bindings[change.kind].field]: change.value };
    // Subscribers may invalidate work synchronously during dispatch or publication.
    const deferred: (() => void)[] = [];
    this.#deferred = deferred;
    try {
      this.#complete(step, header, bytes, intents, expected);
    } finally {
      this.#deferred = undefined;
      for (const action of deferred) action();
      this.#drain();
    }
  }

  #complete(step: Step, header: string, bytes: string, intents: string, expected: Settings) {
    let code: "refused_step" | "refused_commit" = "refused_step";
    if (header === step.fence + ',"status":"ok"}') {
      code = "refused_commit";
      if (bytes === JSON.stringify(expected)) {
        const accepted = commitIntents(settingsPolicy, intents,
          () => this.#commit(bytes, { ...this.#outcome("committed", step.entry.sequence), projection: expected }),
          () => this.#publishStep(step, bytes));
        if (accepted) return;
      }
    }
    if (this.#active !== step) return;
    this.#active = undefined;
    step.entry.settle("refused", code);
    this.#failure(code);
  }

  #publishStep(step: Step, bytes: string) {
    if (this.#active !== step) return;
    this.#active = undefined;
    this.#bytes = bytes;
    this.#generation++;
    this.#failures = 0;
    this.#code = "";
    step.entry.settle("committed");
    this.#publish?.(bytes);
    this.#showStatus();
  }

  #failure(code: string) {
    this.#code = code;
    this.#failures++;
    if (this.status.disabled) this.#flush();
    this.#showStatus();
  }

  #showStatus() {
    this.#busy = false;
    this.#notice(this.status.disabled ? unavailable + " " + fallback : this.#failures ? unavailable : "");
  }

  #fault(code: Fault) {
    if (this.#attempt && !this.#attempt.ready) {
      this.#record?.({ ...this.#outcome(code, null), attempt: this.#attempt.instance });
    }
    const count = !this.#attempt?.ready || !!this.#active;
    this.#retire("failed", code);
    this.#flush();
    if (count) this.#failure(code);
  }

  #cancel(entry: Entry) {
    if (this.#deferred) return void this.#deferred.push(() => this.#cancel(entry));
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

  #flush() {
    for (const entry of this.#queue.splice(0)) entry.settle("superseded");
  }
}
