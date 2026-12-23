import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { deployment, integrity, routes } from "./deployment.mjs";
import { chromium } from "playwright-core";
import { checkHeaders, probeExternal, probePage, probeWorker, serve } from "./pages.mjs";
import { stateConfinement } from "./state-confinement.mjs";

const watchdog = setTimeout(() => { console.error("confinement deadline"); process.exit(1); }, 240_000);
const [dir, scratch, native] = process.argv.slice(2);
const site = await serve(dir);

function replace(frame, index, change) {
  let offset = 0;
  for (let i = 0; i < index; ++i) offset += 4 + frame.readUInt32LE(offset);
  const end = offset + 4 + frame.readUInt32LE(offset);
  const bytes = Buffer.from(change(frame.subarray(offset + 4, end).toString()));
  const length = Buffer.alloc(4);
  length.writeUInt32LE(bytes.length);
  return Buffer.concat([frame.subarray(0, offset), length, bytes, frame.subarray(end)]);
}

async function fixtures() {
  const gallery = await readFile(join(scratch, "gallery.frame"));
  const cases = JSON.parse(await readFile(join(scratch, "cases.json")));
  const expected = cases.find(c => c.name === "gallery").adapter;
  assert.equal(JSON.parse(expected).results[0].result, 9);
  const out = join(scratch, "effects");
  await mkdir(out);
  const env = { ...process.env, VELME_BROWSER_RELEASE: site.manifest.release_id, VELME_DOSSIER: out };
  delete env.VELME_GALLERY_ONLY;
  const run = spawnSync(native, ["--exact", "browser_adapter::parity::native_dossier"], {
    env, encoding: "utf8", timeout: 30_000, killSignal: "SIGKILL",
  });
  assert.equal(run.status, 0, run.error?.message ?? run.stdout + run.stderr);
  assert.match(run.stdout, /1 passed/);
  const snapshot = replace(await readFile(join(out, "snapshot.frame")), 0, text => {
    const header = JSON.parse(text);
    assert.deepEqual(header.probe, {});
    delete header.probe;
    return JSON.stringify(header);
  });
  return { gallery, expected, snapshot };
}

// Observe real transfers and hold real replies across termination. Production exposes no test controls.
function observe() {
  window.pageFetches = [];
  const fetch = window.fetch;
  window.fetch = (path, options) => {
    window.pageFetches.push(path);
    return fetch(path, options);
  };
  window.instances = [];
  window.sent = [];
  const original = window.Worker;
  window.Worker = class extends original {
    constructor(url, options) {
      super(url, options);
      this.role = options?.name;
      if (this.role && this.role !== "shell") window.instances.push(this);
    }
    terminate() {
      this.terminated = true;
      super.terminate();
    }
    postMessage(data, transfers) {
      if (data.op === "inspect" && window.hold) {
        // Interrupt a real write with different input, preserving the submitted file sections.
        const view = new DataView(data.frame.buffer);
        let input = 0;
        for (let i = 0; i < 4; ++i) input += 4 + view.getUint32(input, true);
        const bytes = new TextEncoder().encode('{"path":"data/new","text":"no"}');
        if (view.getUint32(input, true) !== bytes.length) throw Error("unexpected Snapshot input");
        data.frame.set(bytes, input + 4);
        const deliver = this.onmessage;
        this.onmessage = event => {
          if (event.data.ticket) return deliver(event);
          window.held = { deliver, data: event.data };
        };
      }
      super.postMessage(data, transfers);
      if (data.op === "init" && data.bytes.byteLength) throw Error("WASM not transferred");
      if (this.role !== "shell") window.sent.push({ op: data.op, role: this.role, id: data.id, workerId: data.workerId, revision: data.revision });
    }
  };
  const timer = window.setTimeout;
  window.setTimeout = (fn, ms, ...args) => timer(fn, window.short && ms === 30_000 ? 500 : ms, ...args);
}

async function mixed(page) {
  const id = site.manifest.release_id;
  const other = id.replace(/^./, c => c === "0" ? "1" : "0");
  const altered = Buffer.from(site.files.get(site.wasm));
  altered[altered.length - 1] ^= 1;
  const mutate = (path, from, to) => {
    const source = site.files.get(path).toString();
    assert(source.includes(from), from);
    return source.replace(from, to);
  };
  // Rebuild each entry from a changed source, retaining the same WASM and protocol.
  const sha = input => createHash("sha256").update(input).digest("hex");
  const template = await readFile(new URL("../../crates/velme-web/worker.mjs", import.meta.url), "utf8");
  const changed = template.replace("32 * 1024", "31 * 1024");
  assert.notEqual(changed, template);
  const worker = mutate(site.worker, "32 * 1024", "31 * 1024").replace(sha(template), sha(changed));
  const glue = site.files.get(site.glue).toString();
  const source = glue.slice(0, glue.lastIndexOf("\nexport const glueBuild"));
  const revision = source + "\n// another bindgen revision";
  const changedGlue = revision + glue.slice(source.length).replace(sha(source), sha(revision));
  for (const [path, bytes, reason] of [
    ["/manifest.json", JSON.stringify({ ...site.manifest, release_id: other }), "mixed manifest"],
    ["/manifest.json", JSON.stringify({ ...site.manifest,
      sha256: { ...site.manifest.sha256, [site.manifest.controller]: "0".repeat(64) } }), "mixed manifest"],
    ["/manifest.json", Buffer.concat([site.files.get("/manifest.json"), Buffer.from(" ")]), "mixed manifest"],
    ["/manifest.json", "{", "mixed manifest"],
    [site.wasm, altered, "mixed WASM"],
    [site.worker, worker, "mixed handshake"],
    [site.glue, changedGlue, "mixed handshake"],
    [site.glue, mutate(site.glue, id, other), "mixed glue"],
    [site.worker, mutate(site.worker, id, other), "mixed glue"],
    [site.worker, mutate(site.worker, "protocol: protocol()", 'protocol: "old"'), "mixed handshake"],
    [site.worker, mutate(site.worker, "return { build, protocol:", 'return { build: "old", protocol:'), "mixed handshake"],
  ]) {
    site.state.replace.set(path, bytes);
    const refused = await page.evaluate(async () => {
      const before = window.velme.committed;
      window.sent = [];
      const error = await window.velme.start().then(() => "started", e => e.message);
      const initialized = window.sent.some(m => m.op === "init");
      const submit = await window.velme.submit("run", () => true).then(() => "ran", e => e.message);
      const after = window.velme.committed;
      return { error, submit, initialized, loaded: window.sent.some(m => m.op !== "init"),
        retained: !!before.report && before.report === after.report && before.generation === after.generation &&
          before.frame.length === after.frame.length && before.frame.every((b, i) => after.frame[i] === b) };
    });
    assert.deepEqual(refused, { error: reason, submit: "unavailable", initialized: path === site.worker || path === site.glue, loaded: false, retained: true }, path);
    site.state.replace.clear();
  }
  await page.evaluate(() => window.velme.start());
}

async function withinDeadline(promise, message) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(Error(message)), 3000);
    })]);
  } finally {
    clearTimeout(timer);
  }
}

async function p7p1b_stale_report_on_reload(page, load, gallery) {
  assert.ok(await page.evaluate(() => window.velme.committed.report));
  await load(replace(gallery, 4, () => '{"x":5}'));
  assert.equal(await page.evaluate(() => window.velme.committed.report), undefined);
  await load(gallery);
}

// AC-WEB-15, AC-CLI-62: the production Worker's reports, for a gallery project whose lock is edited in place.
async function p13a_signature(load, run, gallery) {
  const checked = async frame => {
    await load(frame);
    return JSON.parse(await run("check"));
  };
  const signed = await checked(gallery);
  const number = [["x", "Number"]];
  assert.deepEqual(signed.signature, {
    goals: [["Double", number, "Number", true], ["AddOne", number, "Number", true], ["Main", number, "Number", true]],
    types: [],
  });
  const lock = change => replace(gallery, 2, change);
  for (const [name, frame, status] of [
    ["unlocked", lock(() => 'version = 1\nlanguage = "0.3"\n'), "ok"],
    ["malformed", lock(() => "not a lock"), "failed"],
    ["stale", replace(gallery, 1, text => text.replace(/plan: "/, 'plan: "Now ')), "ok"],
  ]) {
    const report = await checked(frame);
    assert.equal(report.status, status, name);
    assert.deepEqual(report.signature, signed.signature, name);
  }
  const broken = await checked(replace(gallery, 1, text => text.replace("Number", "Numbr")));
  assert.equal(broken.status, "failed");
  assert(!("signature" in broken));
  for (const [input, paths] of [['{"x":"4"}', [["x"]]], ['{"y":4}', [["x"], ["y"]]], ["[]", [undefined]]]) {
    await load(replace(gallery, 4, () => input));
    const refused = JSON.parse(await run("run"));
    assert.deepEqual(refused.results[0].diagnostics.map(d => d.input), paths, input);
    assert(!("signature" in refused));
  }
  // Conditions near the source cap: their normalized form alone passes the module's 128 MiB.
  const types = Array.from({ length: 1123 }, (_, i) => i);
  const sum = `value${"+1".repeat(15)}>1`;
  const conditions = ["language: velme/0.5",
    ...types.map(i => `type T${i} = Number where ${Array(4).fill(sum).join(" and ")}`),
    "type All:", ...types.map(i => `    f${i}: T${i}`),
    "goal Main(all: All) -> Number:", '    plan: "x"', ""].join("\n");
  assert(conditions.length > 225_000 && conditions.length < 256 * 1024);
  const heavy = await checked(replace(lock(() => 'version = 1\nlanguage = "0.5"\n'), 1, () => conditions));
  assert.equal(heavy.status, "ok");
  assert.equal(heavy.signature.types.length, types.length + 1);
  assert.equal(heavy.signature.types.find(([name]) => name === "T0")[3], Array(4).fill(sum).join(" and "));
  await load(gallery);
}

async function operations(page, { gallery, expected, snapshot }) {
  const load = frame => page.evaluate(bytes => window.velme.load(Uint8Array.from(bytes)), [...frame]);
  const run = op => page.evaluate(op => window.velme.submit(op, scope => {
    if (scope.preview !== (op === "preview")) throw Error("purpose mismatch");
    return true;
  }), op);
  await load(gallery);
  const checked = JSON.parse(await run("check"));
  assert.equal(checked.status, "ok");
  assert.deepEqual(checked.diagnostics, []);
  assert.deepEqual(checked.results, []);
  assert.equal(await run("run"), expected);
  const preview = JSON.parse(await run("preview"));
  assert.equal(preview.status, "ok");
  assert.deepEqual(preview.diagnostics, []);
  assert.equal(preview.results.length, 1);
  const [main] = preview.results;
  assert.equal(main.goal, "Main");
  assert.equal(main.status, "ok");
  assert.deepEqual(main.diagnostics, []);
  assert.equal(main.result, 9);
  assert.deepEqual(main.outbound_preview, {
    data_access: [], incomplete: false, local_files_staged: false,
    prepared_count: 0, requests: [], truncated: false, would_write: [],
  });
  assert.deepEqual(await page.evaluate(() => window.sent.map(s => [s.role, s.op])), [
    ["build", "init"], ["execution", "init"], ["build", "check"],
    ["execution", "inspect"], ["execution", "accept"], ["execution", "inspect"], ["execution", "accept"],
  ]);
  await p7p1b_stale_report_on_reload(page, load, gallery);
  await p13a_signature(load, run, gallery);
  // load must reject the original wire header before a snapshot can normalize it.
  for (const change of [
    text => '{"build":"old",' + text.slice(1),
    text => '{"pre\\u0076iew":true,' + text.slice(1),
    text => text.replace('"preview":false,', ""),
    text => text.replace('"preview":false', '"preview":0'),
    text => text.replace('"files":0', '"files":0.0'),
    text => text.replace('"goal":"Main"', '"goal":"Ma\\u0069n"'),
    text => '{"unknown":true,' + text.slice(1),
    text => text.replace('"fixtures":[]', '"fixtures":[[65536,0]]'),
    text => text.replace('"read":["data"]', '"read":[1]'),
    text => text.replace("b3:", "b4:"),
  ]) {
    await assert.rejects(load(replace(gallery, 0, change)), /malformed_protocol/, change.toString());
    assert.deepEqual(await page.evaluate(() => [...window.velme.committed.frame]), [...gallery]);
  }
  // Exercise the instance boundary directly as well as the controller's global lock.
  const tickets = await page.evaluate(async bytes => {
    const [build, execution] = window.instances;
    const id = 100;
    const send = (worker, message) => new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(Error("ticket deadline")), 3000);
      worker.onmessage = ({ data }) => {
        clearTimeout(timer);
        worker.onmessage = null;
        resolve(data);
      };
      worker.postMessage({ workerId: 2, id, revision: 1, fileGeneration: 0, ...message });
    });
    const inspect = { op: "inspect", frame: Uint8Array.from(bytes) };
    const refused = await send(build, inspect);
    // Use a valid project so only the backing allocation can cause refusal.
    const oversized = new Uint8Array(32 * 1024 * 1024 + 1).subarray(0, bytes.length);
    oversized.set(bytes);
    const large = await send(execution, { ...inspect, frame: oversized });
    const first = await send(execution, inspect);
    const last = await send(execution, inspect);
    if (!first.ticket || !last.ticket || first.ticket === last.ticket) throw Error("missing tickets");
    const stale = await send(execution, { op: "accept", ticket: first.ticket });
    const accept = { op: "accept", ticket: last.ticket };
    const valid = await send(execution, accept);
    const duplicate = await send(execution, accept);
    return [refused.error, large.report, stale.error, valid.report, duplicate.error];
  }, [...gallery]);
  assert.deepEqual(tickets, ["malformed_protocol", "browser_resource_limit", "stale_handle", expected, "stale_handle"]);
  const limit = /browser_resource_limit/;
  await assert.rejects(page.evaluate(bytes => {
    const oversized = new Uint8Array(32 * 1024 * 1024 + 1).subarray(0, bytes.length);
    oversized.set(bytes);
    window.velme.load(oversized);
  }, [...gallery]), limit);
  for (const depth of [128, 129]) {
    await load(replace(gallery, 4, () => "[".repeat(depth) + "0" + "]".repeat(depth)));
    if (depth === 128) assert.match(await run("run"), /VL0902/);
    else await assert.rejects(run("run"), limit);
  }
  await load(replace(gallery, 1, () => " ".repeat(256 * 1024 + 1)));
  await assert.rejects(run("run"), limit);
  await load(snapshot);
  const saved = JSON.parse(await run("run"));
  assert.deepEqual(saved.results[0].saved, [{ path: "data/new" }]);
  const state = () => page.evaluate(() => {
    const { generation, frame, report } = window.velme.committed;
    return { generation, frame: Array.from(frame), report };
  });
  const before = await state();
  assert.equal(before.generation, 1);
  assert(Buffer.from(before.frame).includes(Buffer.from("data/new\x02\0\0\0ok")));
  for (const cancel of [true, false]) {
    const owner = (await Promise.all(page.workers().map(async worker => {
      try { return await worker.evaluate(() => self.name) === "execution" ? worker : null; }
      catch { return null; }
    }))).find(Boolean);
    assert(owner, "no execution Worker");
    // Simulate an unresponsive Worker after it queues a real reply. Cap even this loop.
    await owner.evaluate(() => {
      const send = self.postMessage.bind(self);
      self.postMessage = data => {
        send(data);
        if (data.report) {
          const end = performance.now() + 5000;
          for (let i = 0; i < 1e9 && performance.now() < end; i++) { /* busy */ }
          send({ error: "termination missed" });
        }
      };
    });
    const closed = new Promise(resolve => owner.once("close", resolve));
    await page.evaluate(useTimer => {
      window.held = undefined;
      window.hold = true;
      window.short = useTimer;
      window.outcome = window.velme.submit("run", () => true).then(() => "published", e => e.message);
    }, !cancel);
    await page.waitForFunction(() => window.held?.data.report, null, { timeout: 3000 });
    assert.deepEqual(await page.evaluate(() => window.held.data.changes), [["data/new", "no"]]);
    await assert.rejects(run("check"), /busy/);
    const error = await withinDeadline(page.evaluate(async cancel => {
      window.short = window.hold = false;
      if (cancel) window.velme.cancel();
      return window.outcome;
    }, cancel), cancel ? "cancel did not settle" : "watchdog did not settle");
    assert.equal(error, cancel ? "cancelled" : "timeout");
    await withinDeadline(closed, "execution Worker survived " + error);
    assert.deepEqual(await state(), before, "interruption changed committed data");
    // A queued reply still carries all the old request's valid IDs.
    await page.evaluate(() => {
      const { deliver, data } = window.held;
      deliver({ data: { ...data, report: "stale", changes: [] } });
    });
    assert.deepEqual(await state(), before, "terminated Worker published a queued reply");
    assert(await page.evaluate(() => {
      const [previous, next] = window.instances.slice(-2);
      return previous.terminated && !next.terminated && previous.role === next.role && next.role === "execution";
    }));
    const recovered = await page.evaluate(async () => {
      const { deliver, data } = window.held;
      const fresh = window.velme.submit("run", async () => {
        const instance = window.instances.at(-1);
        const send = instance.onmessage;
        const ids = window.sent.at(-1);
        const current = { ...data, workerId: ids.workerId, id: ids.id, revision: ids.revision,
          fileGeneration: window.velme.committed.generation, report: "stale", changes: [] };
        deliver({ data: current });
        for (const key of ["workerId", "id", "revision", "fileGeneration"]) {
          send({ data: { ...current, [key]: -1 } });
        }
        return true;
      });
      return fresh;
    });
    assert.notEqual(recovered, "stale");
    const result = JSON.parse(recovered).results[0];
    assert.equal(result.status, "ok");
    assert.equal(result.result, "ok", "replacement must read the committed file");
    before.report = recovered;
    assert.deepEqual(await state(), before, "recovery must not republish an unchanged file");
  }
  await mixed(page);
  assert(JSON.parse(await run("run")).results.length);
}

try {
  const publication = JSON.parse(await readFile(join(dir, "..", "manifest.json")));
  for (const name of ["index.html", "manifest.json"]) {
    assert.equal(publication.sha256[name], createHash("sha256").update(site.files.get("/" + name)).digest("hex"), name);
    delete publication.sha256[name];
  }
  assert.deepEqual(publication, site.manifest);
  const inputs = await fixtures();
  await probeExternal(site);
  const browser = await chromium.launch({ headless: true });
  try {
    assert.equal(browser.version(), "156.0.8078.4");
    await integrity(browser, site);
    await deployment(browser, site);
    await routes(browser, site);
    site.hits.length = 0;
    const page = await browser.newPage();
    // Disable the HTTP cache for the substituted-response cases only in this browser.
    const outside = [];
    await page.route("**/*", route => {
      const url = route.request().url();
      if (new URL(url).origin === site.origin) return route.continue();
      outside.push(url);
      return route.abort();
    });
    await page.addInitScript(observe);
    const responses = [];
    page.on("response", response => {
      if (response.url() === site.origin + site.worker && response.request().resourceType() === "script") {
        responses.push(response);
      }
    });
    await checkHeaders(page, site);
    await page.waitForFunction(() => document.querySelector("#status").textContent === "Ready");
    await page.waitForFunction(() => window.velme.shell.status.ready);
    const workers = page.workers().filter(w => w.url() === site.origin + site.worker);
    assert.equal(workers.length, 2);
    assert.deepEqual((await Promise.all(workers.map(w => w.evaluate(() => self.name)))).sort(), ["build", "execution"]);
    for (const worker of workers) {
      await probeWorker(worker, site, true);
      assert(await worker.evaluate(async url => {
        const { memory } = await (await import(url)).default();
        // Grow to one page past the cap, accounting for the instance's existing pages.
        const pages = memory.buffer.byteLength / 65536;
        if (pages > 2048) return false;
        try { memory.grow(2049 - pages); } catch (error) { return error instanceof RangeError; }
        return false;
      }, site.origin + site.glue), "128 MiB maximum");
    }
    await probePage(page, site, true);
    await operations(page, inputs);
    // Account for the whole lifetime, including startup, failed handshakes and replacements.
    // Each Worker gets exactly one entry and one glue request outside the page's own fetches.
    const { count, fetches } = await page.evaluate(() => ({
      count: window.instances.length, fetches: window.pageFetches,
    }));
    assert(count > 2, "missing restart coverage");
    assert.equal(responses.length, count, "actual Worker responses");
    for (const response of responses) {
      assert.equal(response.status(), 200);
      for (const [name, value] of Object.entries(site.rules.get(site.worker))) {
        assert.equal(await response.headerValue(name), value, "Worker response " + name);
      }
    }
    const allowed = ["/", "/" + site.manifest.controller, ...fetches,
      ...Object.keys(site.manifest.sha256).filter(name => name.endsWith(".css")).map(name => "/" + name)];
    allowed.push(site.shellWorker, site.glue);
    for (let i = 0; i < count; i++) allowed.push(site.worker, site.glue);
    // D-309: the Stage 1 binding is inside the controller, so reading the state table loads no other chunk.
    assert.deepEqual(outside, [], "cross-origin egress");
    assert.deepEqual([...site.hits].sort(), allowed.sort(), "unexpected Worker egress");
    await stateConfinement(browser, site);
  } finally {
    await browser.close();
  }
} finally {
  site.server.close();
  clearTimeout(watchdog);
}
