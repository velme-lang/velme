import init, { inspect, protocol, glueBuild, glueSource } from "./velme_web.js";

// Stamped independently of the glue and the transferred WASM (R-WEB-02).
const build = "__VELME_RELEASE__";
const workerSource = "__VELME_WORKER__";
let memory;
let role;

export async function initialize(data) {
  if (role || data?.op !== "init" || !["build", "execution"].includes(data.role) ||
      !(data.bytes instanceof ArrayBuffer) || Object.keys(data).length !== 3) throw Error(malformed);
  role = data.role;
  if (glueBuild !== build) throw Error("mixed glue");
  const digest = await crypto.subtle.digest("SHA-256", data.bytes);
  const id = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("");
  if (id !== build) throw Error("mixed Worker");
  ({ memory } = await init({ module_or_path: data.bytes }));
  return { build, protocol: protocol(), role, workerSource, glueSource };
}

globalThis.velmeHost = Object.freeze({
  admit_inspection: discard,
  utc: () => Date.now(),
  monotonic: () => performance.now(),
  entropy() {
    const [high, low] = crypto.getRandomValues(new Uint32Array(2));
    return (high >>> 11) * 2 ** 32 + low;
  },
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
  if (!memory || !data || (role === "build") !== (data.op === "check")) throw Error(malformed);
  const inspecting = data.op === "inspect" || data.op === "check";
  if (!inspecting && data.op !== "accept") throw Error(malformed);
  const payload = inspecting ? "frame" : "ticket";
  if (Object.keys(data).some(key => key !== "op" && key !== payload && !Object.hasOwn(ids, key)) ||
      Object.values(ids).some(value => !Number.isSafeInteger(value) || value < 0)) throw Error(malformed);

  if (inspecting) {
    const frame = data.frame;
    if (!(frame instanceof Uint8Array) || !(frame.buffer instanceof ArrayBuffer)) throw Error(malformed);
    if (frame.buffer.byteLength > maxFrame) return { report: "browser_resource_limit", changes: [] };
    const ticket = crypto.randomUUID();
    const inspection = inspect(build, frame, BigInt(ids.revision), BigInt(ids.fileGeneration), frame.buffer.byteLength, role === "build");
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
    self.postMessage(data?.op === "init" ? await initialize(data) : handle(data));
  } catch (error) {
    self.postMessage({ error: error.message ?? malformed });
  }
};
