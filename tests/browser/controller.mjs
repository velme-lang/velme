let active;
let sequence = 0;

function accept(worker, reply) {
  if (!active || active.worker !== worker || active.id !== reply.id) return false;
  active = undefined;
  return true;
}

export async function run(input, cancel = false) {
  const worker = new Worker("./worker.mjs", { type: "module" });
  const id = ++sequence;
  active = { worker, id };
  let timer, cancelTimer;
  try {
    return await new Promise((resolve, reject) => {
      timer = setTimeout(() => reject(Error("case expired")), cancel ? 4_000 : 30_000);
      worker.onerror = event => reject(Error(event.message));
      worker.onmessage = ({ data }) => {
        if (data.error || !data.report || data.id !== id) return reject(Error(data.error || "invalid reply"));
        if (!cancel) {
          if (!accept(worker, data) || accept(worker, data)) return reject(Error("publication failed"));
          resolve({ report: data.report, changes: data.changes });
          return;
        }
        // Hold an actual reply across termination, as if queued during cancellation.
        const before = Atomics.load(input.progress, 0);
        cancelTimer = setTimeout(() => {
          if (Atomics.load(input.progress, 0) <= before) return reject(Error("no work before termination"));
          worker.terminate();
          active = undefined;
          resolve({ worker, data });
        }, 50);
      };
      worker.postMessage({ ...input, id, stress: cancel });
    });
  } finally {
    clearTimeout(timer);
    clearTimeout(cancelTimer);
    worker.terminate();
    active = undefined;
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
  if (accept(stale.worker, stale.data) || accept(stale.worker, { ...stale.data, id: sequence }) ||
      accept(active.worker, stale.data)) throw Error("stale publication");
  const report = await fresh;
  if (Atomics.load(progress, 0) !== stopped) throw Error("cancelled Worker still running");
  return report;
}
