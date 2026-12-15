import { Controller, frame, boot } from "./controller.mjs";

function check(ok, message) {
  if (!ok) throw Error(message);
}

// Header, source, lock, config, input, artifacts, then path/text or URL/body pairs.
function firstPayload(bytes) {
  const end = 4 + new DataView(bytes.buffer).getUint32(0, true);
  const header = JSON.parse(new TextDecoder().decode(bytes.subarray(4, end)));
  return 5 + header.artifacts.length + 1;
}

// Replace a single section, keeping every other byte of the locked case intact.
function replace(bytes, index, change) {
  const view = new DataView(bytes.buffer);
  let offset = 0;
  for (let i = 0; i < index; ++i) offset += 4 + view.getUint32(offset, true);
  const length = view.getUint32(offset, true);
  const start = offset + 4;
  const old = new TextDecoder().decode(bytes.subarray(start, start + length));
  const value = change(old);
  check(value !== old, "unchanged replacement");
  const field = new TextEncoder().encode(value);
  const result = new Uint8Array(bytes.length - length + field.length);
  result.set(bytes.subarray(0, offset));
  new DataView(result.buffer).setUint32(offset, field.length, true);
  result.set(field, start);
  result.set(bytes.subarray(start + length), start + field.length);
  return result;
}

async function withWorker(entry, test) {
  const worker = new Worker(entry, { type: "module" });
  const controller = new Controller(worker);
  function send(message) {
    return new Promise((resolve, reject) => {
      worker.onerror = event => reject(Error(event.message));
      worker.onmessage = ({ data }) => {
        for (const key of ["workerId", "id", "revision", "fileGeneration"]) {
          if (data[key] !== message[key]) return reject(Error("wrong " + key));
        }
        resolve(data);
      };
      worker.postMessage(message);
    });
  }
  let timer;
  try {
    if (entry === "./worker.mjs") await boot(worker);
    await Promise.race([
      test(controller, worker, send),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(Error("Worker boundary deadline")), 30_000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
    worker.terminate();
  }
}

function refused(reply, error, label) {
  check(reply.error === error && !reply.report && !reply.ticket && !reply.changes?.length,
    label + " should refuse without publication, got " + (reply.error ?? "success"));
}

// AC-RUN-67. Check both the response stream and the Worker input view.
export async function p7b_g8_5_bounded_frame(utc, seed) {
  const cap = 32 * 1024 * 1024;
  const original = globalThis.fetch;
  const bytes = new Uint8Array(cap + 1);
  try {
    for (const [length, size, expectedReads] of [[cap + 1, 0, 0], [null, cap, 2], [1, cap + 1, 2]]) {
      let reads = 0, cancelled = false;
      globalThis.fetch = async () => ({
        ok: true, headers: new Headers(length === null ? {} : { "Content-Length": length }),
        body: { getReader: () => ({
          read: async () => {
            if (++reads === 1) return { value: bytes.subarray(0, cap) };
            if (reads === 2 && size > cap) return { value: bytes.subarray(cap) };
            return { done: true };
          },
          cancel: async () => { cancelled = true; },
          releaseLock() {},
        }) },
      });
      const result = await frame("bounded").catch(error => error.message);
      check(reads === expectedReads, "read past frame boundary");
      if (size === cap) check(result.length === cap && !cancelled, "full frame refused");
      else check(result === "browser_resource_limit" && cancelled, "oversize stream not cancelled");
    }
  } finally {
    globalThis.fetch = original;
  }
  await withWorker("./parity-worker.mjs", async (controller, worker, send) => {
    const ids = controller.begin(7, 3);
    const reply = await send({ ...ids, op: "inspect", frame: bytes.subarray(0, 4), utc, seed });
    check(reply.report === "browser_resource_limit" && !reply.ticket && !reply.changes.length,
      "oversize backing buffer");
    check(reply.executions === 0, "oversize frame executed");
  });
}

// AC-RUN-66. Count actual Rust accept dispatches, including runs with no changes.
export async function p7b_g8_1_inspection(utc, seed) {
  await withWorker("./parity-worker.mjs", async (controller, worker, send) => {
    const ids = controller.begin(7, 3);
    const snapshot = await frame("snapshot");
    const hit = await frame("hit");
    const inspect = async (bytes, tags = ids) => {
      const reply = await send({ ...tags, op: "inspect", frame: bytes, utc, seed });
      check(reply.ticket && reply.scope && !reply.report && !reply.changes && reply.executions === 0,
        "inspection must precede execution: " + JSON.stringify(reply));
      return reply;
    };
    const accept = (ticket, tags = ids) => send({ ...tags, op: "accept", ticket });
    const stale = async (ticket, label, tags = ids, count = 0) => {
      const reply = await accept(ticket, tags);
      refused(reply, "stale_handle", label);
      check(reply.executions === count, "unexpected execution for " + label);
    };
    await stale(undefined, "no inspection");
    const first = await inspect(snapshot);
    await stale(undefined, "no ticket");
    await stale("unknown", "wrong ticket");
    const { read, write, fetch, send: routes, limits } = first.scope;
    check(first.scope.goal === "Snapshot" && !first.scope.preview && read.length === 1 && read[0] === "data" &&
      write.length === 1 && write[0] === "data" && !fetch.length && !routes.length &&
      limits.write_max_files === 1000, "effective roots and limits " + JSON.stringify(first.scope));
    const preview = (await inspect(await frame("preview"))).scope;
    const [route] = preview.send;
    check(preview.preview && preview.send.length === 1 && route.label === "events" &&
      route.origin === "https://api.example.net" && route.template === "/events" &&
      route.methods.includes("POST"), "effective send route");
    const time = (await inspect(await frame("seed"))).scope;
    check(time.now_ms === utc && time.seed === seed, "effective clock and seed");
    const allowed = (await inspect(hit)).scope;
    check(allowed.fetch.length === 1 && allowed.fetch[0] === "rates.example", "effective fetch");
    const denied = replace(hit, 0, text => JSON.stringify({ ...JSON.parse(text), fetch: [] }));
    for (const [label, before, after, tags] of [
      ["revision", snapshot, snapshot, { ...ids, revision: ids.revision + 1 }],
      ["files", snapshot, replace(snapshot, firstPayload(snapshot), () => "edited"), ids],
      ["fixtures", hit, replace(hit, firstPayload(hit), () => "new body"), ids],
      ["input", snapshot, replace(snapshot, 4, text => text.replace('"ok"', '"hi"')), ids],
      ["grants", hit, denied, ids],
    ]) {
      const old = await inspect(before);
      const fresh = await inspect(after, tags);
      check(old.ticket !== fresh.ticket, "ticket reused for " + label);
      if (label === "grants") check(!fresh.scope.fetch.length, "excluded fetch grant");
      await stale(old.ticket, label);
    }
    for (const key of Object.keys(ids)) {
      const old = await inspect(snapshot);
      await stale(old.ticket, key, { ...ids, [key]: ids[key] + 1 });
    }
    const last = await inspect(snapshot);
    // AC-CMP-13, p7b_g8_r2_rejected_build_keeps_inspection
    for (const [key, value] of [["build", "0".repeat(64)], ["protocol", "mismatch"]]) {
      const frame = replace(snapshot, 0, text => JSON.stringify({ ...JSON.parse(text), [key]: value }));
      const rejected = await send({ ...ids, op: "inspect", frame, utc, seed });
      refused(rejected, "malformed_protocol", key);
      check(rejected.executions === 0, "rejected inspection executed");
    }
    refused(await send({ ...ids, op: "inspect", frame: snapshot.subarray(0, -1), utc, seed }),
      "malformed_protocol", "truncated replacement");
    const result = await accept(last.ticket);
    check(result.executions === 1 && result.report && JSON.stringify(result.changes) === '[["data/new","ok"]]',
      "valid ticket failed");
    await stale(last.ticket, "second acceptance", ids, 1);
  });
}

// AC-WEB-01. Exercise the same staged module and frame as the release gallery.
export async function p7b_g8_3_release_controls() {
  await withWorker("./worker.mjs", async (controller, worker, send) => {
    const ids = controller.begin(1, 0);
    const inspect = { ...ids, op: "inspect", frame: await frame("gallery") };
    const controls = { utc: 0, seed: 1, timeout: true, stress: true, progress: null, expected: "", rejectAt: 0 };
    for (const [key, value] of Object.entries(controls)) {
      refused(await send({ ...inspect, [key]: value }), "malformed_protocol", "inspect " + key);
    }
    const { ticket, scope } = await send(inspect);
    check(ticket && scope.goal === "Main", "release inspection");
    const accept = { ...ids, op: "accept", ticket };
    for (const [key, value] of Object.entries(controls)) {
      refused(await send({ ...accept, [key]: value }), "malformed_protocol", "accept " + key);
    }
    check((await send(accept)).report, "valid release acceptance");
  });
}

// AC-RUN-66 / AC-CMP-13. Hold a real write reply while only the editor state changes.
export async function p7b_g8_4_publication(utc, seed) {
  await withWorker("./parity-worker.mjs", async (controller, worker, send) => {
    const bytes = await frame("snapshot");
    const applied = [];
    function apply(reply) {
      const result = controller.publish(worker, reply);
      if (result) applied.push(...result.changes);
    }
    for (const key of ["revision", "fileGeneration", "workerId", "id", "valid"]) {
      const ids = controller.begin(8, 2);
      const { ticket } = await send({ ...ids, op: "inspect", frame: bytes, utc, seed });
      const reply = await send({ ...ids, op: "accept", ticket });
      check(reply.changes?.length === 1, "missing delayed write");
      if (key === "revision") controller.edit(9, 2);
      if (key === "fileGeneration") controller.edit(8, 3);
      if (key === "workerId" || key === "id") reply[key]++;
      apply(reply);
      apply(reply);
      check(applied.length === (key === "valid" ? 1 : 0), "wrong publication for " + key);
    }
    check(JSON.stringify(applied) === '[["data/new","ok"]]', "wrong applied file");
  });
}
