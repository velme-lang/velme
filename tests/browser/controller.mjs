let workerSequence = 0;
let sequence = 0;

const maxFrame = 32 * 1024 * 1024;

// Content-Length can be absent or describe compressed bytes. Enforce the cap
// on the decoded stream before growing the frame or transferring it to a Worker.
export async function frame(name, signal = AbortSignal.timeout(30_000)) {
  const response = await fetch("./" + name + ".frame", { signal });
  if (!response.ok || !response.body) throw Error("missing frame " + name);
  const reader = response.body.getReader();
  let bytes = new Uint8Array(0);
  let used = 0;
  try {
    if (Number(response.headers.get("content-length")) > maxFrame) throw Error("browser_resource_limit");
    for (let reads = 0; reads <= maxFrame; ++reads) {
      const { done, value } = await reader.read();
      if (done) return used === bytes.length ? bytes : bytes.slice(0, used);
      if (!value.length) throw Error("empty frame chunk");
      if (value.length > maxFrame - used) throw Error("browser_resource_limit");
      const end = used + value.length;
      if (end > bytes.length) {
        const grown = new Uint8Array(Math.min(maxFrame, Math.max(end, bytes.length * 2)));
        grown.set(bytes);
        bytes = grown;
      }
      bytes.set(value, used);
      used = end;
    }
    throw Error("browser_resource_limit");
  } catch (error) {
    await reader.cancel().catch(() => {});
    throw error;
  } finally {
    reader.releaseLock();
  }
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

// A project edit can invalidate an in-flight completion without replacing its Worker.
export class Controller {
  constructor(worker) {
    this.worker = worker;
    this.workerId = ++workerSequence;
  }

  begin(revision, fileGeneration) {
    this.id = ++sequence;
    this.edit(revision, fileGeneration);
    return { workerId: this.workerId, id: this.id, revision, fileGeneration };
  }

  edit(revision, fileGeneration) {
    this.revision = revision;
    this.fileGeneration = fileGeneration;
  }

  matches(worker, reply) {
    return this.id !== undefined && this.worker === worker && this.workerId === reply.workerId &&
      this.id === reply.id && this.revision === reply.revision && this.fileGeneration === reply.fileGeneration;
  }

  publish(worker, reply) {
    if (!this.matches(worker, reply) || !reply.report || !Array.isArray(reply.changes)) return false;
    this.id = undefined;
    return { report: reply.report, changes: reply.changes };
  }
}

export async function boot(worker) {
  const response = await fetch("./velme_web_bg.wasm", { signal: AbortSignal.timeout(30_000) });
  if (!response.ok) throw Error("release WASM");
  const bytes = await response.arrayBuffer();
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(Error("release startup deadline")), 30_000);
    worker.onerror = event => { clearTimeout(timer); reject(Error(event.message)); };
    worker.onmessage = ({ data }) => {
      clearTimeout(timer);
      if (data.error || !data.build || !data.protocol) reject(Error(data.error ?? "release startup"));
      else resolve();
    };
    worker.postMessage({ op: "init", role: "execution", bytes }, [bytes]);
  });
}

let active;

export async function run(input, cancel = false) {
  const worker = new Worker(input.release ? "./worker.mjs" : "./parity-worker.mjs", { type: "module" });
  const controller = new Controller(worker);
  active = controller;
  const ids = controller.begin(input.revision ?? 1, input.fileGeneration ?? 0);
  let timer, cancelTimer;
  const request = new AbortController();
  try {
    if (input.release) await boot(worker);
    return await new Promise((resolve, reject) => {
      timer = setTimeout(() => reject(Error("case expired")), cancel ? 4_000 : 30_000);
      worker.onerror = event => reject(Error(event.message));
      worker.onmessage = ({ data }) => {
        if (controller !== active || !controller.matches(worker, data)) return reject(Error("stale reply"));
        if (data.error) return reject(Error(data.error));
        if (data.ticket && data.scope) {
          // The dossier accepts the projection returned for this exact inspection.
          worker.postMessage({ ...ids, op: "accept", ticket: data.ticket });
          return;
        }
        if (!data.report) return reject(Error("invalid reply"));
        if (!cancel) {
          const result = controller.publish(worker, data);
          if (!result || controller.publish(worker, data)) return reject(Error("publication failed"));
          resolve(result);
          return;
        }
        // Hold an actual reply across termination, as if queued during cancellation.
        const before = Atomics.load(input.progress, 0);
        cancelTimer = setTimeout(() => {
          if (Atomics.load(input.progress, 0) <= before) return reject(Error("no work before termination"));
          worker.terminate();
          resolve({ worker, data });
        }, 50);
      };
      frame(input.name, request.signal).then(bytes => {
        if (input.name === "read-back") bytes = publish(bytes, input.changes);
        const controls = input.release ? {} : { ...input, stress: cancel };
        worker.postMessage({ ...controls, ...ids, op: "inspect", frame: bytes }, [bytes.buffer]);
      }).catch(error => {
        if (error.message === "browser_resource_limit" && !cancel) {
          resolve({ report: error.message, changes: [] });
        } else {
          reject(error);
        }
      });
    });
  } finally {
    request.abort();
    clearTimeout(timer);
    clearTimeout(cancelTimer);
    worker.terminate();
    if (active === controller) active = undefined;
  }
}

export async function watchdog(input) {
  const progress = new Int32Array(new SharedArrayBuffer(4));
  // Finding 3: an oversized stress frame must never count as execution.
  for (const rejectAt of [0, 1]) {
    let rejected = false;
    try {
      await run({ ...input, progress, rejectAt }, true);
    } catch (error) {
      if (!error.message.includes("stress report mismatch")) throw error;
      rejected = true;
    }
    if (!rejected || Atomics.load(progress, 0)) throw Error("rejected work counted");
  }
  const stale = await run({ ...input, progress }, true);
  // Termination of a busy Worker is asynchronous. Require a quiet interval
  // inside the watchdog case's independent eight-second process deadline.
  let stopped = Atomics.load(progress, 0);
  let quiet = false;
  for (let attempt = 0; attempt < 40; ++attempt) {
    await new Promise(resolve => setTimeout(resolve, 100));
    const current = Atomics.load(progress, 0);
    if (current === stopped) {
      quiet = true;
      break;
    }
    stopped = current;
  }
  if (!quiet) throw Error("Worker termination deadline");
  const fresh = run(input);
  if (active.publish(stale.worker, stale.data) || active.publish(stale.worker, { ...stale.data, id: sequence }) ||
      active.publish(active.worker, stale.data)) throw Error("stale publication");
  const report = await fresh;
  if (Atomics.load(progress, 0) !== stopped) throw Error("cancelled Worker still running");
  return report;
}
