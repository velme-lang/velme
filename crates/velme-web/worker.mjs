import init, { draft, inspect, protocol, glueBuild, glueSource, BuildSession, ProviderPort } from "./velme_web.js";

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
const u64Max = 18446744073709551615n;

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
const encoder = new TextEncoder();

function discard() {
  pending?.inspection.free();
  pending = undefined;
}

function parseId(value) {
  if (typeof value === "string" && /^(0|[1-9]\d{0,19})$/.test(value)) {
    const n = BigInt(value);
    if (n <= u64Max) return n;
  }
  if (Number.isSafeInteger(value) && value >= 0) return BigInt(value);
  throw Error(malformed);
}

function parseDecimalId(value) {
  if (typeof value === "string" && /^(0|[1-9]\d{0,19})$/.test(value)) {
    const n = BigInt(value);
    if (n <= u64Max) return value;
  }
  throw Error(malformed);
}

// Dedicated velme-web/1 provider port (R-SEC-22). Never attached to the execution Worker.
let channel;
let provider;
let pasteSession;
let wakeTimer;

function clearWake() {
  if (wakeTimer !== undefined) {
    clearTimeout(wakeTimer);
    wakeTimer = undefined;
  }
}

function scheduleWake() {
  clearWake();
  if (!provider) return;
  const delay = provider.next_wake_ms();
  if (delay >= 0) wakeTimer = setTimeout(() => pumpPort(undefined, new Uint8Array(0)), Math.max(0, Math.ceil(delay)));
}

function emitPort(meta) {
  const parsed = JSON.parse(meta);
  if (parsed.tag === "dispatch") {
    const body = provider.take_body();
    channel.postMessage({ meta, body }, [body.buffer]);
  } else {
    channel.postMessage({ meta });
    if (parsed.tag === "terminal") self.postMessage({ op: "build_summaries", summaries: provider.summaries() });
  }
}

function checkMemory() {
  if (memory.buffer.byteLength > 128 * 1024 * 1024) throw Error("linear memory limit");
}

function pumpPort(meta, body) {
  if (!provider || !channel) return;
  clearWake();
  try {
    const wasIdle = provider.is_idle();
    const out = provider.receive_port(meta, body);
    try {
      checkMemory();
    } catch (error) {
      provider.invalidate();
      throw error;
    }
    if (out) emitPort(out);
    const result = provider.take_result();
    if (result) self.postMessage({ op: "build_done", result, summaries: provider.summaries() });
    if (!wasIdle && provider.is_idle()) {
      self.postMessage({ op: "port_idle", summaries: provider.summaries() });
    }
    scheduleWake();
  } catch (error) {
    const code = typeof error === "string" ? error : (error?.message ?? malformed);
    self.postMessage({ op: "build_error", error: code, summaries: provider ? provider.summaries() : "[]" });
    if (provider?.is_idle()) self.postMessage({ op: "port_idle", summaries: provider.summaries() });
    scheduleWake();
  }
}

function onPortMessage({ data }) {
  if (!channel) return;
  const validShape = data && typeof data === "object" && !Array.isArray(data) &&
    Object.keys(data).every(k => k === "meta" || k === "body") &&
    typeof data.meta === "string" && encoder.encode(data.meta).length <= 4096 &&
    (data.body === undefined || (data.body instanceof Uint8Array && data.body.buffer instanceof ArrayBuffer && data.body.buffer.byteLength <= maxFrame));
  if (!provider) {
    if (!validShape || data.body !== undefined) {
      self.postMessage({ op: "port_bound", error: malformed });
      return;
    }
    try {
      provider = new ProviderPort(build, data.meta);
      checkMemory();
      self.postMessage({ op: "port_bound", ok: true });
    } catch (error) {
      self.postMessage({ op: "port_bound", error: typeof error === "string" ? error : (error?.message ?? malformed) });
    }
    return;
  }
  if (!validShape) {
    // Pass an empty string so an active build emits a single safe malformed_protocol terminal.
    pumpPort("", new Uint8Array(0));
    return;
  }
  pumpPort(data.meta, data.body ?? new Uint8Array(0));
}

function attachPort(data) {
  if (!memory || role !== "build" || channel || !(data.port instanceof MessagePort) || Object.keys(data).length !== 2) {
    throw Error(malformed);
  }
  channel = data.port;
  channel.onmessage = onPortMessage;
  channel.onmessageerror = () => pumpPort("", new Uint8Array(0));
  return { op: "port_attached", ok: true };
}

function beginBuild(data) {
  if (!memory || role !== "build" || !provider || !channel || (pasteSession && !pasteSession.is_idle())) {
    throw Error(malformed);
  }
  if (Object.keys(data).some(k => !["op", "settings", "frame"].includes(k)) ||
      typeof data.settings !== "string" || !(data.frame instanceof Uint8Array) ||
      !(data.frame.buffer instanceof ArrayBuffer)) throw Error(malformed);
  if (data.frame.buffer.byteLength > maxFrame) return { op: "build_error", error: "browser_resource_limit" };
  const raw = provider.begin_build(build, data.settings, data.frame);
  try {
    const reply = JSON.parse(raw);
    checkMemory();
    if (reply.status === "disclosed" && reply.disclose) {
      const disclosedBuild = JSON.parse(reply.disclose).build;
      channel.postMessage({ meta: reply.disclose });
      return {
        op: "build_disclosed",
        build: disclosedBuild,
        goals: reply.goals,
        requestText: reply.request_text,
        requestBytes: reply.request_bytes,
        cached: reply.cached,
        summaries: provider.summaries(),
      };
    }
    return { op: "build_done", result: reply.refused, summaries: provider.summaries() };
  } catch (error) {
    provider.invalidate();
    throw error;
  }
}

function beginPaste(data) {
  if (!memory || role !== "build" || (provider && !provider.is_idle())) throw Error(malformed);
  if (Object.keys(data).some(k => !["op", "opId", "settings", "frame"].includes(k)) ||
      typeof data.settings !== "string" || !(data.frame instanceof Uint8Array) ||
      !(data.frame.buffer instanceof ArrayBuffer)) throw Error(malformed);
  const opId = parseDecimalId(data.opId);
  if (data.frame.buffer.byteLength > maxFrame) return { op: "paste_error", opId, error: "browser_resource_limit" };
  pasteSession ??= new BuildSession();
  const raw = pasteSession.begin_paste(build, data.settings, data.frame);
  try {
    const reply = JSON.parse(raw);
    checkMemory();
    return { op: "paste_reply", opId, status: reply.status, prompt: reply.prompt ?? null, result: reply.result ?? null };
  } catch (error) {
    pasteSession.cancel_paste(undefined);
    throw error;
  }
}

function submitPaste(data) {
  if (!memory || role !== "build" || !pasteSession) throw Error(malformed);
  if (Object.keys(data).some(k => !["op", "opId", "submission", "reply"].includes(k)) ||
      typeof data.submission !== "string" || !(data.reply instanceof Uint8Array) ||
      !(data.reply.buffer instanceof ArrayBuffer)) throw Error(malformed);
  const opId = parseDecimalId(data.opId);
  if (data.reply.buffer.byteLength > maxFrame) return { op: "paste_error", opId, error: "browser_resource_limit" };
  const raw = pasteSession.submit_paste(data.submission, data.reply);
  try {
    const reply = JSON.parse(raw);
    checkMemory();
    return { op: "paste_reply", opId, status: reply.status, prompt: reply.prompt ?? null, result: reply.result ?? null };
  } catch (error) {
    pasteSession.cancel_paste(undefined);
    throw error;
  }
}

function cancelPaste(data) {
  if (!memory || role !== "build") throw Error(malformed);
  if (Object.keys(data).some(k => !["op", "opId", "session"].includes(k))) throw Error(malformed);
  const opId = parseDecimalId(data.opId);
  const session = data.session === undefined ? undefined : parseDecimalId(data.session);
  const cancelled = pasteSession ? pasteSession.cancel_paste(session) : false;
  return { op: "paste_cancelled", opId, cancelled };
}

// One drafting request (R-WEB-19). It reads no project and leaves no ticket.
function ask({ op, workerId, id, frame, ...rest }) {
  const ids = { workerId, id };
  try {
    if (!memory || role !== "execution" || Object.keys(rest).length || !(frame instanceof Uint8Array) ||
        !(frame.buffer instanceof ArrayBuffer)) throw malformed;
    parseId(workerId);
    parseId(id);
    if (frame.buffer.byteLength > maxFrame) throw "browser_resource_limit";
    const answer = draft(frame);
    checkMemory();
    return { op, ...ids, answer };
  } catch (error) {
    // Rust refuses with a tag. Anything else is a trap: no memory or no stack was left, so it ends as a limit does.
    const tag = typeof error === "string" ? error : error.message === malformed ? malformed : "browser_resource_limit";
    return { op, ...ids, error: tag };
  }
}

function dispatch(data, ids) {
  if (!memory || !data || (role === "build") !== (data.op === "check")) throw Error(malformed);
  const inspecting = data.op === "inspect" || data.op === "check";
  if (!inspecting && data.op !== "accept") throw Error(malformed);
  const payload = inspecting ? "frame" : "ticket";
  if (Object.keys(data).some(key => key !== "op" && key !== payload && !Object.hasOwn(ids, key))) throw Error(malformed);
  const parsed = {
    workerId: parseId(ids.workerId),
    id: parseId(ids.id),
    revision: parseId(ids.revision),
    fileGeneration: parseId(ids.fileGeneration),
  };

  if (inspecting) {
    const frame = data.frame;
    if (!(frame instanceof Uint8Array) || !(frame.buffer instanceof ArrayBuffer)) throw Error(malformed);
    if (frame.buffer.byteLength > maxFrame) return { report: "browser_resource_limit", changes: [] };
    const ticket = crypto.randomUUID();
    const inspection = inspect(build, frame, parsed.revision, parsed.fileGeneration, frame.buffer.byteLength, role === "build");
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
  if (data?.op === "attach_port") {
    try { return attachPort(data); } catch (error) { return { op: "port_attached", error: error.message ?? malformed }; }
  }
  if (data?.op === "build") {
    try { return beginBuild(data); } catch (error) {
      return { op: "build_error", error: typeof error === "string" ? error : (error?.message ?? malformed) };
    }
  }
  if (data?.op === "paste_begin") {
    try { return beginPaste(data); } catch (error) {
      return { op: "paste_error", opId: data?.opId, error: typeof error === "string" ? error : (error?.message ?? malformed) };
    }
  }
  if (data?.op === "paste_submit") {
    try { return submitPaste(data); } catch (error) {
      return { op: "paste_error", opId: data?.opId, error: typeof error === "string" ? error : (error?.message ?? malformed) };
    }
  }
  if (data?.op === "paste_cancel") {
    try { return cancelPaste(data); } catch (error) {
      return { op: "paste_error", opId: data?.opId, error: typeof error === "string" ? error : (error?.message ?? malformed) };
    }
  }
  if (data?.op === "draft") return ask(data);
  if (data?.op === "summaries") {
    if (!memory || role !== "build") return { op: "summaries", error: malformed };
    return { op: "summaries", summaries: provider ? provider.summaries() : "[]" };
  }
  const { workerId, id, revision, fileGeneration } = data ?? {};
  const ids = { workerId, id, revision, fileGeneration };
  try {
    const result = dispatch(data, ids);
    checkMemory();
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
