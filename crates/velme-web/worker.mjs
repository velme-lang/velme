import init, { inspect } from "./velme_web.js";

async function load() {
  const response = await fetch(new URL("./velme_web_bg.wasm", import.meta.url));
  if (!response.ok) throw Error("missing runtime");
  const bytes = await response.arrayBuffer();
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  const build = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("");
  const { memory } = await init({ module_or_path: bytes });
  return { memory, build };
}

globalThis.velmeHost = Object.freeze({
  utc: () => Date.now(),
  monotonic: () => performance.now(),
  entropy() {
    const [high, low] = crypto.getRandomValues(new Uint32Array(2));
    return (high >>> 11) * 2 ** 32 + low;
  },
});

let build;
let memory;
export const ready = load().then(runtime => {
  ({ build, memory } = runtime);
});

const maxFrame = 32 * 1024 * 1024;

function decode(bytes) {
  if (bytes.length > maxFrame) throw Error("oversize reply");
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  let offset = 0;
  function section() {
    const size = view.getUint32(offset, true);
    const start = offset + 4;
    offset = start + size;
    if (offset > bytes.length) throw Error("truncated reply");
    return decoder.decode(bytes.subarray(start, offset));
  }
  const report = section();
  const changes = [];
  for (let i = 0; i < 1000 && offset < bytes.length; ++i) changes.push([section(), section()]);
  if (offset !== bytes.length) throw Error("extra reply sections");
  return { report, changes };
}

let pending;
const malformed = "malformed_protocol";
const stale = "stale_handle";

function discard() {
  pending?.inspection.free();
  pending = undefined;
}

function dispatch(data, ids) {
  if (!data) throw Error(malformed);
  const inspecting = data.op === "inspect";
  if (!inspecting && data.op !== "accept") throw Error(malformed);
  if (inspecting) discard();
  const payload = inspecting ? "frame" : "ticket";
  if (Object.keys(data).some(key => key !== "op" && key !== payload && !Object.hasOwn(ids, key)) ||
      Object.values(ids).some(value => !Number.isSafeInteger(value) || value < 0)) throw Error(malformed);

  if (inspecting) {
    const frame = data.frame;
    if (!(frame instanceof Uint8Array) || !(frame.buffer instanceof ArrayBuffer)) throw Error(malformed);
    if (frame.buffer.byteLength > maxFrame) return { report: "browser_resource_limit", changes: [] };
    const ticket = crypto.randomUUID();
    const inspection = inspect(build, frame, BigInt(ids.revision), BigInt(ids.fileGeneration), frame.buffer.byteLength);
    let scope;
    try {
      const projection = inspection.scope();
      if (projection !== undefined) scope = JSON.parse(projection);
    } catch (error) {
      inspection.free();
      throw error;
    }
    if (!scope) return decode(inspection.refusal());
    pending = { ids, ticket, inspection };
    return { scope, ticket };
  }

  if (!pending || data.ticket !== pending.ticket) throw Error(stale);
  if (Object.keys(ids).some(key => ids[key] !== pending.ids[key])) {
    discard();
    throw Error(stale);
  }
  const { inspection } = pending;
  pending = undefined;
  return decode(inspection.accept());
}

export function handle(data) {
  const { workerId, id, revision, fileGeneration } = data ?? {};
  const ids = { workerId, id, revision, fileGeneration };
  try {
    const result = dispatch(data, ids);
    if (memory.buffer.byteLength > 128 * 1024 * 1024) throw Error("linear memory limit");
    return { ...ids, ...result };
  } catch (error) {
    if (error === "browser_resource_limit") return { ...ids, report: error, changes: [] };
    return { ...ids, error: error.message ?? String(error) };
  }
}

self.onmessage = async ({ data }) => {
  try {
    await ready;
  } catch (error) {
    const { workerId, id, revision, fileGeneration } = data ?? {};
    self.postMessage({ workerId, id, revision, fileGeneration, error: error.message ?? String(error) });
    return;
  }
  self.postMessage(handle(data));
};
