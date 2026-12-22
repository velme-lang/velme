import { readFileSync } from "node:fs";
import { ShellLane } from "../shell.ts";
import { frame, sections } from "../stage1.ts";

const pin = { id: "r", glueSource: "g", shellWorkerSource: "source", shellWorker: "w", shellTable: "t" };
const [settings, ...others] = JSON.parse(readFileSync(new URL("../../tests/browser/shell.json", import.meta.url))).demos;
const record = { ...settings, initial: JSON.stringify({ font: "monospace", size: "16", theme: "system" }),
  events: settings.events.map(e => ({ ...e, payload: "Change", payloads: e.payloads?.map(p => JSON.stringify(p)) ?? null })) };
const theme = { kind: "set_theme", value: "dark" };
const font = { kind: "set_font", value: "Menlo" };
const size = { kind: "set_size", value: "24" };
const turn = () => new Promise(resolve => setImmediate(resolve));

function harness(t, accept = true, demo = record, asset, create, id = "r", identity, change) {
  const timers = [];
  const instances = [];
  const notices = [];
  const commits = [];
  const shellTable = identity?.shellTable ?? "t";
  const sha256 = { "shell-table.json": shellTable, "shell-worker.mjs": "w",
    [`releases/${id}/shell-table-${shellTable}.json`]: shellTable, [`releases/${id}/shell-worker-w.mjs`]: "w" };
  const manifest = { release_id: id, shell_table: "shell-table.json", workers: { shell: "shell-worker.mjs" }, sha256 };
  const demos = [structuredClone(demo), ...others.map(other => ({
    ...structuredClone(other), initial: JSON.stringify(other.initial),
    events: other.events.map(e => ({ ...e, payload: "Change", payloads: e.payloads?.map(p => JSON.stringify(p)) ?? null })),
  }))];
  change?.(demos);
  const table = new TextEncoder().encode(JSON.stringify({ release: id, format: "velme-shell-table/1", demos })).buffer;
  const entry = new ArrayBuffer(1);
  const binding = identity ? { ...pin, id, shellTable, glueSource: identity.glueSource,
    shellWorkerSource: identity.workerSource } : { ...pin, id };
  const release = { manifest, pin: binding, wasm: entry,
    asset: asset ?? (async path => path.endsWith("json") ? table : entry),
    digest: async bytes => bytes === table ? shellTable : "w" };
  globalThis.window = { setTimeout(fn, ms) { timers.push({ fn, ms }); return undefined; } };
  globalThis.Worker = class {
    constructor() { instances.push(this); }
    messages = [];
    postMessage(data) { this.messages.push(data); this.last = data; }
    terminate() { this.dead = true; }
    ready(extra) {
      this.handshake(extra);
      this.warm();
    }
    // Answer the untimed step of each enabled record.
    warm() {
      for (let i = 0; i < 1 + others.length && !this.dead && this.last.frame && JSON.parse(sections(this.last.frame)[0]).event === "0"; i++) this.reply();
    }
    handshake(extra) {
      this.onmessage({ data: { role: "shell", protocol: "velme-web/1", build: id, instance: this.last.instance,
        glueSource: "g", shellTable: "t", workerSource: "source", ...extra } });
    }
    reply(...args) {
      const reply = stepReply(this.last.frame, ...args);
      this.onmessage({ data: { op: "step", reply } });
      return () => this.onmessage({ data: { op: "step", reply } });
    }
  };
  const lane = create?.(release) ?? new ShellLane(release, bytes => { if (accept) commits.push(bytes); return accept; }, s => notices.push(s));
  t.after(() => { lane.dispose(); delete globalThis.window; delete globalThis.Worker; });
  lane.start();
  return { lane, timers, notices, commits, instances, latest: () => instances.at(-1) };
}

export function stepReply(request, extra = {}, intents = "[]", patch = {}, status = "ok") {
  const [header, state, input] = sections(request);
  const { kind, demo, ...ids } = JSON.parse(header);
  const { value } = JSON.parse(input);
  const bytes = JSON.stringify({ ...JSON.parse(state), [{ panel: "selected", selection: "row" }[demo] ?? kind.slice(4)]:
    demo === "layout" ? Math.max(30, Math.min(70, value)) : value, ...patch });
  return frame([JSON.stringify({ ...ids, record: demo, ...extra, status }), bytes, intents]);
}

export { harness, theme, font, size, turn, record };
