import init, { protocol, glueBuild, glueSource, StateWorker } from "./velme_web.js";

// Shared template for the Stage 1 and shell Workers (D-305, D-327). Its role is fixed here, so no message can turn it into a build or execution
// Worker, and it imports only the state export: no provider port, no project frames, no effects.
const role = "state";
const shell = role === "shell";
const build = "__VELME_RELEASE__";
const workerSource = "__VELME_WORKER__";
const stateTable = "__VELME_STATE_TABLE__";
const malformed = "malformed_protocol";
const codes = ["invalid_state", "invalid_intent", "fuel", "not_pinned", malformed];
const maxFrame = 256 * 1024;
let memory;
let adapter;

async function sha256(bytes) {
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("");
}

class MemoryLimit extends Error {}

function checkMemory() {
  if (memory.buffer.byteLength > 128 * 1024 * 1024) throw new MemoryLimit("linear memory limit");
}

// D-307: a step error carries one code, never free text. A code the adapter returned leaves it usable; a trap or the
// memory limit poisons this instance, which refuses every later step until the host restarts the Worker.
function stepError(error) {
  if (typeof error === "string" && codes.includes(error)) return error;
  if (error instanceof Error && error.message === malformed && !(error instanceof MemoryLimit)) return malformed;
  adapter = undefined;
  return error instanceof MemoryLimit ? "fuel" : malformed;
}

async function initialize(data) {
  if (memory || data?.op !== "init" || !(data.bytes instanceof ArrayBuffer) || !(data.table instanceof ArrayBuffer) ||
      Object.keys(data).length !== (shell ? 4 : 3) ||
      (shell && (typeof data.instance !== "string" || !/^[1-9]\d{0,19}$/.test(data.instance)))) throw Error(malformed);
  if (glueBuild !== build) throw Error("mixed glue");
  if (await sha256(data.bytes) !== build) throw Error("mixed Worker");
  if (await sha256(data.table) !== stateTable) throw Error("mixed state table");
  ({ memory } = await init({ module_or_path: data.bytes }));
  const table = new Uint8Array(data.table);
  adapter = shell ? StateWorker.shell(build, table) : new StateWorker(build, table);
  checkMemory();
  const identity = { build, protocol: protocol(), role, workerSource, glueSource };
  return shell ? { ...identity, shellTable: stateTable, instance: data.instance } : { ...identity, stateTable };
}

function step(data) {
  if (!adapter || data?.op !== "step" || Object.keys(data).length !== 2 || !(data.frame instanceof Uint8Array) ||
      !(data.frame.buffer instanceof ArrayBuffer) || data.frame.buffer.byteLength > maxFrame) throw Error(malformed);
  const reply = adapter.step(data.frame);
  checkMemory();
  return reply;
}

self.onmessage = async ({ data }) => {
  if (data?.op === "init") {
    try {
      self.postMessage(await initialize(data));
    } catch (error) {
      self.postMessage({ error: typeof error === "string" ? error : (error?.message ?? malformed) });
    }
    return;
  }
  try {
    const reply = step(data);
    self.postMessage({ op: "step", reply }, [reply.buffer]);
  } catch (error) {
    self.postMessage({ op: "step", error: stepError(error) });
  }
};
