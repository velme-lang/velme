// Only the parity build loads this driver. Use the production message boundary
// for both the externally accepted case and the driver's repeated probes.
import { handle, initialize } from "./worker.mjs";

const ready = fetch("./velme_web_bg.wasm", { signal: AbortSignal.timeout(30_000) })
  .then(response => response.arrayBuffer())
  .then(bytes => initialize({ op: "init", role: "execution", bytes }));

const host = globalThis.velmeHost;
let sources = host;
let executions = 0;
globalThis.velmeHost = {
  admit_inspection: host.admit_inspection,
  observe_accept: () => ++executions,
  utc: () => sources.utc(),
  entropy: () => sources.entropy(),
  monotonic: () => sources.monotonic(),
};

function run(ids, frame) {
  const inspection = handle({ ...ids, op: "inspect", frame });
  const result = inspection.ticket
    ? handle({ ...ids, op: "accept", ticket: inspection.ticket })
    : inspection;
  if (result.error) throw Error(result.error);
  return result;
}

// Working sizes differ by pointer width. Find both sides on this engine without
// changing the locked payload, then insist the first admitted byte gives the full report.
function liveBoundary(ids, frame, expected) {
  const size = new DataView(frame.buffer).getUint32(0, true);
  const header = JSON.parse(new TextDecoder().decode(frame.subarray(4, 4 + size)));
  function at(live) {
    header.probe.live = live;
    const control = new TextEncoder().encode(JSON.stringify(header));
    const probe = new Uint8Array(frame.length - size + control.length);
    new DataView(probe.buffer).setUint32(0, control.length, true);
    probe.set(control, 4);
    probe.set(frame.subarray(4 + size), 4 + control.length);
    return run(ids, probe).report;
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

function request(frame, rejectAt, iteration) {
  if (rejectAt !== iteration) return frame;
  const oversized = new Uint8Array(4 + 65537);
  new DataView(oversized.buffer).setUint32(0, 65537, true);
  return oversized;
}

let controls;
self.onmessage = async ({ data }) => {
  const { workerId, id, revision, fileGeneration, op } = data;
  const ids = { workerId, id, revision, fileGeneration };
  try {
    await ready;
    let result;
    if (op === "inspect") {
      controls = data;
      const { utc, seed, timeout, stress, frame, rejectAt } = data;
      let elapsed = 0;
      sources = stress ? host : {
        utc: () => utc,
        entropy: () => seed,
        monotonic: () => timeout ? (elapsed += 600_000) : 0,
      };
      result = handle({ ...ids, op, frame: request(frame, rejectAt, 0) });
    } else {
      result = handle(data);
    }
    if (!result.report) return self.postMessage({ ...result, executions });
    const { name, stress, frame, rejectAt, expected, progress } = controls;
    if (stress && result.report !== expected) throw Error("stress report mismatch");
    // p7b_g8_5_fitting_stop keeps VL0603 at the first fitting byte.
    if (name === "base" || name === "timeout") liveBoundary(ids, frame, result.report);
    self.postMessage({ ...result, executions });
    if (stress) {
      for (let i = 1; i <= 100_000; ++i) {
        const next = run(ids, request(frame, rejectAt, i));
        if (next.report !== expected) throw Error("stress report mismatch");
        Atomics.add(progress, 0, 1);
      }
      throw Error("watchdog did not terminate the Worker");
    }
  } catch (error) {
    self.postMessage({ ...ids, error: error.message ?? String(error) });
  }
};
