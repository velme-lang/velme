import init, { execute } from "./velme_web.js";

async function load() {
  const response = await fetch(new URL("./velme_web_bg.wasm", import.meta.url));
  if (!response.ok) throw Error("missing runtime");
  const bytes = await response.arrayBuffer();
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  const build = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("");
  const { memory } = await init({ module_or_path: bytes });
  return { memory, build };
}

const ready = load();
let build;
let memory;
const host = {
  utc: () => Date.now(),
  monotonic: () => performance.now(),
  entropy() {
    const [high, low] = crypto.getRandomValues(new Uint32Array(2));
    return (high >>> 11) * 2 ** 32 + low;
  },
};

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

// Finding 1: only the actual snapshot reply supplies the fresh Worker's file sections.
function publish(frame, changes) {
  if (changes.length !== 1) throw Error("missing committed change");
  const encoder = new TextEncoder();
  const fields = changes[0].map(text => encoder.encode(text));
  const size = frame.length + fields.reduce((sum, field) => sum + 4 + field.length, 0);
  if (size > maxFrame) throw Error("oversize import");
  const bytes = new Uint8Array(size);
  bytes.set(frame);
  let offset = frame.length;
  for (const field of fields) {
    new DataView(bytes.buffer).setUint32(offset, field.length, true);
    bytes.set(field, offset + 4);
    offset += 4 + field.length;
  }
  return bytes;
}

function run(frame) {
  if (frame.byteLength > maxFrame) throw Error("oversize Worker frame");
  try {
    const bytes = execute(build, frame);
    if (memory.buffer.byteLength > 128 * 1024 * 1024) throw Error("linear memory limit");
    return decode(bytes);
  } catch (error) {
    if (error === "browser_resource_limit") return { report: error, changes: [] };
    throw error; // Includes WebAssembly.RuntimeError and allocation failures.
  }
}

// Working sizes differ by pointer width. Find both sides on this engine without
// changing the locked payload, then insist the first admitted byte gives the full report.
function liveBoundary(frame, expected) {
  const size = new DataView(frame.buffer).getUint32(0, true);
  const header = JSON.parse(new TextDecoder().decode(frame.subarray(4, 4 + size)));
  function at(live) {
    header.probe.live = live;
    const control = new TextEncoder().encode(JSON.stringify(header));
    const probe = new Uint8Array(frame.length - size + control.length);
    new DataView(probe.buffer).setUint32(0, control.length, true);
    probe.set(control, 4);
    probe.set(frame.subarray(4 + size), 4 + control.length);
    return run(probe).report;
  }
  let low = 1, high = 128 * 1024 * 1024;
  for (let step = 0; step < 28 && high - low > 1; ++step) {
    const mid = Math.floor((low + high) / 2);
    const result = at(mid);
    if (result === "browser_resource_limit") low = mid;
    else if (result === expected) high = mid;
    else throw Error("partial result at live memory boundary");
  }
  if (high !== low + 1 || at(low) !== "browser_resource_limit" ||
      at(high) !== expected || at(high + 1) !== expected) throw Error("live memory boundary");
}

self.onmessage = async ({ data }) => {
  try {
    ({ memory, build } = await ready);
    const { id, name, utc, seed, timeout, stress } = data;
    const response = await fetch("./" + name + ".frame");
    if (!response.ok) throw Error("missing frame " + name);
    let frame = new Uint8Array(await response.arrayBuffer());
    if (name === "read-back") frame = publish(frame, data.changes);
    let elapsed = 0;
    globalThis.velmeHost = stress ? host : {
      utc: () => utc,
      entropy: () => seed,
      monotonic: () => timeout ? (elapsed += 600_000) : 0,
    };
    function checkedRun(iteration) {
      let request = frame;
      if (data.rejectAt === iteration) {
        request = new Uint8Array(4 + 65537);
        new DataView(request.buffer).setUint32(0, 65537, true);
      }
      const reply = run(request);
      if (stress && reply.report !== data.expected) throw Error("stress report mismatch");
      return reply;
    }
    const { report, changes } = checkedRun(0);
    if (name === "base") liveBoundary(frame, report);
    self.postMessage({ id, report, changes });
    if (stress) {
      // Keep executing real locked work until the host terminates this Worker.
      for (let i = 0; i < 100_000; ++i) {
        checkedRun(i + 1);
        Atomics.add(data.progress, 0, 1);
      }
      throw Error("watchdog did not terminate the Worker");
    }
  } catch (error) {
    self.postMessage({ error: String(error) });
  }
};
