// AC-SEC-22 extended to the Stage 1 state Worker (D-305): enforced Worker headers and CSP, zero egress, no nested
// Workers, a role no message can switch, substituted table or Worker bytes refused before any step, and termination
// that commits nothing while the next Worker restarts from the committed state.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { probeWorker } from "./pages.mjs";

const sha = input => createHash("sha256").update(input).digest("hex");
const tea = '{"name":"Green tea","price":4.5,"sku":"green-tea"}';

function count() {
  window.stateWorkers = 0;
  const Original = window.Worker;
  window.Worker = class extends Original {
    constructor(url, options) {
      super(url, options);
      if (options?.name === "state") window.stateWorkers++;
    }
  };
}

async function start(page) {
  return page.evaluate(async () => {
    window.stateWorkers = 0;
    window.host?.terminate();
    window.host = await window.velme.stateHost();
    const error = await window.host.start().then(() => "started", e => e.message);
    const step = await window.host.step("cart", "add", '{"lines":[],"selected":"","total":0}',
      '{"name":"Green tea","price":4.5,"sku":"green-tea"}', { epoch: "1", revision: "1", generation: "0" })
      .then(r => r.status, e => e.message);
    return { error, step, created: window.stateWorkers };
  });
}

// Each substitution is refused, and the table ones before a state Worker exists.
async function substitutions(page, site) {
  const id = site.manifest.release_id;
  const other = id.replace(/^./, c => c === "0" ? "1" : "0");
  const table = site.files.get(site.stateTable);
  const altered = Buffer.from(table);
  altered[altered.length - 2] ^= 1;
  const entry = site.files.get(site.stateWorker).toString();
  const mutate = (from, to) => {
    assert(entry.includes(from), from);
    return entry.replace(from, to);
  };
  const template = await readFile(new URL("../../crates/velme-web/state-worker.mjs", import.meta.url), "utf8");
  const changed = template.replace("256 * 1024", "255 * 1024");
  assert.notEqual(changed, template);
  for (const [path, bytes, reason, created] of [
    [site.stateTable, altered, "mixed state table", 0],
    [site.stateTable, Buffer.concat([table, Buffer.from(" ")]), "mixed state table", 0],
    [site.stateTable, "{", "mixed state table", 0],
    [site.stateWorker, mutate("256 * 1024", "255 * 1024").replace(sha(template), sha(changed)), "mixed handshake", 1],
    [site.stateWorker, mutate(`const build = "${id}"`, `const build = "${other}"`), "mixed glue", 1],
    [site.stateWorker, mutate('const role = "state"', 'const role = "build"'), "mixed handshake", 1],
    [site.stateWorker, mutate("protocol: protocol()", 'protocol: "old"'), "mixed handshake", 1],
    [site.stateWorker, mutate(site.manifest.sha256["state-table.json"], "0".repeat(64)), "mixed state table", 1],
  ]) {
    site.state.replace.set(path, bytes);
    const outcome = await start(page);
    assert.deepEqual(outcome, { error: reason, step: "unavailable", created }, path + " " + reason);
    site.state.replace.clear();
  }
}

export async function stateConfinement(browser, site) {
  const page = await browser.newPage();
  const problems = [];
  page.on("pageerror", error => problems.push(error.message));
  const outside = [];
  await page.route("**/*", route => {
    const url = route.request().url();
    if (new URL(url).origin === site.origin) return route.continue();
    outside.push(url);
    return route.abort();
  });
  await page.addInitScript(count);
  const responses = [];
  page.on("response", response => {
    if (response.url() === site.origin + site.stateWorker) responses.push(response);
  });
  try {
    await page.goto(site.origin);
    await page.waitForFunction(() => document.querySelector("#status").textContent === "Ready");
    await substitutions(page, site);

    const start = site.hits.length;
    const pending = page.waitForEvent("worker", { predicate: w => w.url() === site.origin + site.stateWorker });
    assert.deepEqual(await (async () => {
      const outcome = page.evaluate(async () => {
        window.stateWorkers = 0;
        window.host = await window.velme.stateHost();
        await window.host.start();
        return window.host.demos.map(demo => demo.id);
      });
      return outcome;
    })(), ["cart", "form"]);
    const worker = await pending;
    assert.equal(await worker.evaluate(() => self.name), "state");
    await probeWorker(worker, site, true);
    assert(await worker.evaluate(async url => {
      const { memory } = await (await import(url)).default();
      const pages = memory.buffer.byteLength / 65536;
      if (pages > 2048) return false;
      try { memory.grow(2049 - pages); } catch (error) { return error instanceof RangeError; }
      return false;
    }, site.origin + site.glue), "state Worker 128 MiB maximum");

    const run = await page.evaluate(async tea => {
      const fence = generation => ({ epoch: "1", revision: "1", generation });
      const empty = '{"lines":[],"selected":"","total":0}';
      const ok = await window.host.step("cart", "add", empty, tea, fence("0"));
      const refused = await window.host.step("cart", "add", '{"selected":"","lines":[],"total":0}', tea, fence("1"));
      const busy = [window.host.step("cart", "add", empty, tea, fence("1")),
        window.host.step("cart", "add", empty, tea, fence("1"))];
      const second = await Promise.allSettled(busy);
      // Terminating with a step in flight commits nothing; a fresh Worker restarts from the committed state.
      const inflight = window.host.step("cart", "remove", ok.nextState, '{"sku":"green-tea"}', fence("2"));
      window.host.terminate();
      const terminated = await inflight.then(r => r.status, e => e.message);
      const stopped = await window.host.step("cart", "add", empty, tea, fence("2")).then(r => r.status, e => e.message);
      await window.host.start();
      const resumed = await window.host.step("cart", "remove", ok.nextState, '{"sku":"green-tea"}', fence("2"));
      return { ok, refused, second: second.map(s => s.status === "fulfilled" ? s.value.status : s.reason.message),
        terminated, stopped, resumed, created: window.stateWorkers };
    }, tea);
    assert.equal(run.ok.status, "ok");
    assert.equal(run.ok.intents, '[{"kind":"scroll","target":"cart.lines"}]');
    assert.deepEqual(run.refused, { status: "refused", code: "invalid_state" });
    assert.deepEqual(run.second, ["ok", "busy"]);
    assert.equal(run.terminated, "terminated");
    assert.equal(run.stopped, "unavailable");
    assert.deepEqual(run.resumed, { status: "ok", nextState: '{"lines":[],"selected":"","total":0}',
      intents: '[{"kind":"focus","target":"cart.lines"}]' });
    assert.equal(run.created, 2);

    // The role is fixed by the entry: an init naming a role, or any execution or build message, is refused.
    const direct = await page.evaluate(async path => {
      const worker = new Worker(path, { type: "module" });
      const ask = message => new Promise(resolve => {
        worker.onmessage = ({ data }) => resolve(data.error ?? "accepted");
        worker.postMessage(message);
      });
      const results = [
        await ask({ op: "init", role: "build", bytes: new ArrayBuffer(8), table: new ArrayBuffer(8) }),
        await ask({ op: "inspect", frame: new Uint8Array(8), workerId: 1, id: 1, revision: 1, fileGeneration: 0 }),
        await ask({ op: "attach_port" }),
        await ask({ op: "step", frame: new Uint8Array(8) }),
      ];
      worker.terminate();
      return results;
    }, site.stateWorker);
    assert.deepEqual(direct, Array(4).fill("malformed_protocol"));

    assert(responses.length >= 3, "state Worker responses");
    for (const response of responses) {
      assert.equal(response.status(), 200);
      for (const [name, value] of Object.entries(site.rules.get(site.stateWorker))) {
        assert.equal(await response.headerValue(name), value, "state Worker response " + name);
      }
    }
    // After the probe page loaded: only the entry, its glue, the verified table and the probe's own glue import.
    const hits = site.hits.slice(start).filter(path => !path.startsWith("/probe"));
    const allowed = new Set([site.stateWorker, site.glue, site.stateTable]);
    assert.deepEqual(hits.filter(path => !allowed.has(path)), [], "unexpected state Worker egress");
    assert.deepEqual(outside, [], "cross-origin egress");
    assert.deepEqual(problems, [], "page errors");
  } finally {
    await page.evaluate(() => window.host?.terminate()).catch(() => {});
    await page.close();
  }
}
