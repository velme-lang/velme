// AC-WEB-06. Interpose only on page delivery and the clock. All four Workers run the staged release.
import { shadow, mutants, settingsDomain, settingsParity } from "../../playground/tests/shadow.mjs";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { chromium } from "playwright-core";
import { grants, probeWorker, serve } from "./pages.mjs";

const watchdog = setTimeout(() => { console.error("shell Worker deadline"); process.exit(1); }, 120_000);
const [dir, effectPath, captures] = process.argv.slice(2);
const site = await serve(dir);
const browser = await chromium.launch({ headless: true });
const theme = { kind: "set_theme", value: "dark" };
const font = { kind: "set_font", value: "Courier" };
const size = { kind: "set_size", value: "20" };
const outside = [];

function instrument(stall) {
  const timers = [];
  const now = performance.now.bind(performance);
  let elapsed = 0;
  performance.now = () => now() + elapsed;
  const schedule = window.setTimeout;
  window.setTimeout = (fn, ms, ...args) => {
    if (ms === 100 && trace.dropDemo && !trace.demoDropped) {
      trace.demoTimeout = fn;
      return 0;
    }
    if (ms === 100 && window.trace?.freeze) return schedule(fn, 5000, ...args);
    if (ms === 30000) timers.push(fn);
    return schedule(fn, ms, ...args);
  };
  window.trace = { stall, ports: 0, sent: [], received: [], starts: 0, stops: 0, steps: [], late: [], hold: "" };
  const trace = window.trace;
  trace.advance = () => { elapsed += 30001; };
  trace.timers = timers;
  trace.demoStops = 0;
  window.Worker = class extends Worker {
    constructor(url, options) {
      super(url, options);
      this.role = options.name;
      if (this.role === "shell") {
        trace.starts++;
      }
      this.addEventListener("message", event => {
        const data = event.data;
        if (this.role === "shell") {
          trace.ports += event.ports.length;
          trace.received.push(data.op ?? data.role);
          if (data.role) {
            trace.identity = data;
            if (trace.wrong) Object.assign(data, trace.wrong);
            if (trace.stall) {
              event.stopImmediatePropagation();
              const deliver = this.onmessage;
              trace.late.push(() => deliver(event));
            }
          }
          if (data.op === "step" && trace.freeze) {
            event.stopImmediatePropagation();
            const deliver = this.onmessage;
            trace.release = () => deliver(event);
          }
        }
        if (this.role === trace.hold && (this.role !== "build" || trace.operation === "build")) {
          event.stopImmediatePropagation();
          const deliver = this.onmessage;
          trace.resume = () => { trace.hold = ""; delete trace.resume; deliver(event); };
        }
      });
    }
    terminate() {
      if (this.role === "shell") trace.stops++;
      if (this.role === "state") trace.demoStops++;
      super.terminate();
    }
    postMessage(data, transfer = []) {
      if (this.role === "shell") {
        trace.sent.push(data.op);
        trace.ports += transfer.filter(t => t instanceof MessagePort).length;
        if (data.op === "init") {
          trace.expire = timers.at(-1);
          if (!trace.init) trace.init = structuredClone(data);
        }
        if (data.op === "step") {
          const view = new DataView(data.frame.buffer);
          const n = view.getUint32(0, true);
          const text = new TextDecoder();
          trace.steps.push([JSON.parse(text.decode(data.frame.slice(4, 4 + n))),
            JSON.parse(text.decode(data.frame.slice(8 + n, 8 + n + view.getUint32(4 + n, true))))]);
        }
      }
      if (this.role === "state" && data.op === "step" && trace.dropDemo) {
        trace.demoDropped = true;
        return;
      }
      if (this.role === trace.hold) trace.operation = data.op;
      super.postMessage(data, transfer);
    }
  };
}

const status = page => page.evaluate(() => window.velme.shell.status);
const submit = (page, change) => page.evaluate(change => window.velme.shell.submit(change).result, change);
const ready = page => page.waitForFunction(() => window.velme.shell.status.ready);
const notice = (page, text) => page.locator("footer [role=status]", { hasText: text }).waitFor();
async function capture(page, name) {
  if (captures) await page.screenshot({ path: captures + "/" + name + ".png" });
}
async function visit(stall = false, shadow = false) {
  const page = await browser.newPage();
  page.setDefaultTimeout(6000);
  await page.route("**/*", route => {
    if (new URL(route.request().url()).origin === site.origin) return route.continue();
    outside.push(route.request().url());
    return route.abort();
  });
  await page.addInitScript(instrument, stall);
  if (shadow) await page.addInitScript({ content: `window.shadowRequest = ${request};` });
  await page.goto(site.origin);
  await page.waitForFunction(() => window.trace.identity);
  return page;
}

async function isolated(page) {
  const [ports, sent, received, summaries] = await page.evaluate(() =>
    [trace.ports, trace.sent, trace.received, window.velme.summaries]);
  assert.equal(ports, 0);
  assert(sent.includes("init") && sent.every(op => ["init", "step"].includes(op)));
  assert(received.includes("shell") && received.every(op => ["shell", "step"].includes(op)));
  assert.deepEqual(summaries, []);
  await page.close();
}

async function deadlines(initialFull, restartFull) {
  const page = await visit(true);
  for (const [index, full] of [initialFull, restartFull, true].entries()) {
    if (index) {
      // A restart needs a new action. Cancelling it can leave the startup queue empty.
      await page.evaluate(change => window.velme.shell.submit(change).cancel(), theme);
    }
    await page.waitForFunction(n => trace.late.length === n, index + 1);
    if (full) {
      const outcome = await page.evaluate(change => {
        window.pending = Array.from({ length: 8 }, () => window.velme.shell.submit(change).result);
        return window.velme.shell.submit(change).result;
      }, theme);
      assert.equal(outcome, "overflow");
      await notice(page, "busy");
    }
    assert.equal((await status(page)).failures, index);
    const result = await page.evaluate(async full => {
      trace.expire();
      trace.late.at(-1)();
      trace.expire();
      return [trace.steps.length, trace.starts, trace.stops, full ? await Promise.all(window.pending) : []];
    }, full);
    assert.deepEqual(result, [0, index + 1, index + 1, full ? Array(8).fill("superseded") : []]);
    const state = await status(page);
    assert.equal(state.ready, false);
    assert.equal(state.code, "startup_timeout");
    assert.equal(state.failures, index + 1);
    await notice(page, "previous settings");
    if (!index) await capture(page, "failure");
  }
  await notice(page, "built-in");
  await capture(page, "fallback");
  assert.equal(await submit(page, theme), "disabled");
  assert.equal(await page.evaluate(() => trace.starts), 3);
  await isolated(page);
}

// The deadline runs from initiation even when the event loop delivers expiry after the awaited work.
async function elapsedDeadline() {
  const page = await visit(true);
  await page.evaluate(() => {
    trace.advance();
    trace.late[0]();
  });
  const state = await status(page);
  assert.equal(state.code, "startup_timeout", "readiness after deadline");
  assert.equal(state.ready, false);
  assert.equal(state.failures, 1);
  await page.evaluate(() => trace.expire());

  const armed = await page.evaluate(change => {
    const fetchAsset = window.fetch;
    const before = trace.timers.length;
    const pin = new Promise(resolve => { trace.finishPin = resolve; });
    trace.fetches = 0;
    window.fetch = async (...args) => {
      if (String(args[0]).includes("/shell-")) {
        trace.fetches++;
        await pin;
      }
      return fetchAsset(...args);
    };
    window.pending = window.velme.shell.submit(change).result;
    return [trace.fetches, trace.timers.length - before];
  }, theme);
  assert.deepEqual(armed, [2, 1], "startup timer must cover pin verification");
  await page.evaluate(() => { trace.advance(); trace.finishPin(); });
  await page.waitForFunction(() => trace.starts > 1 || window.velme.shell.status.failures > 1);
  assert.equal(await page.evaluate(() => trace.starts), 1, "expired pin must not start a Worker");
  assert.equal(await page.evaluate(() => window.pending), "superseded");
  await page.evaluate(() => trace.timers.at(-1)());
  const restart = await status(page);
  assert.equal(restart.code, "startup_timeout");
  assert.equal(restart.failures, 2);
  await isolated(page);
}

async function protocol() {
  const page = await visit();
  await ready(page);
  const worker = page.workers().find(w => w.url() === site.origin + site.shellWorker);
  assert.equal(await worker.evaluate(() => self.name), "shell");
  await probeWorker(worker, site, true);
  const hello = await page.evaluate(() => trace.identity);
  assert.equal(hello.role, "shell");
  assert.equal(hello.build, site.manifest.release_id);
  assert.equal(hello.shellTable, site.manifest.sha256["shell-table.json"]);
  assert.equal(hello.instance, "1");
  for (const wrong of [{ role: "state" }, { build: "stale" }, { instance: "1" }, { shellTable: "demo" },
    { workerSource: "demo" }, { glueSource: "other" }]) {
    await page.evaluate(wrong => { trace.wrong = wrong; window.velme.shell.reset(); }, wrong);
    assert.equal(await submit(page, theme), "superseded");
    assert.equal((await status(page)).code, "handshake");
    await page.evaluate(() => { trace.wrong = null; });
    assert.equal(await submit(page, theme), "committed");
  }

  // Delay delivery within one browser turn for the fence probes. A valid reply must still settle its own step.
  const fields = ["release", "instance", "epoch", "record", "generation", "event"];
  const seen = await page.evaluate(async ({ fields, theme }) => {
    const lane = window.velme.shell;
    const before = lane.status.generation;
    const results = [];
    const original = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function(data, transfer) {
      if (this.role === "shell" && data.op === "step") {
        const deliver = this.onmessage;
        this.onmessage = event => {
          const bytes = event.data.reply;
          const n = new DataView(bytes.buffer).getUint32(0, true);
          const header = new TextDecoder().decode(bytes.slice(4, 4 + n));
          for (const field of fields) {
            const copy = bytes.slice();
            const marker = '"' + field + '":"';
            if (!header.includes(marker)) throw Error(field);
            const at = 4 + header.indexOf(marker) + marker.length;
            copy[at] = copy[at] === 57 ? 56 : 57;
            deliver({ data: { op: "step", reply: copy } });
            results.push(lane.status.generation);
          }
          this.onmessage = deliver;
          deliver(event);
          deliver(event);
        };
      }
      original.call(this, data, transfer);
    };
    const outcome = await lane.submit(theme).result;
    Worker.prototype.postMessage = original;
    return { results, outcome, before, after: lane.status.generation };
  }, { fields, theme });
  assert.equal(seen.outcome, "committed");
  assert.deepEqual(seen.results, Array(6).fill(seen.before));
  assert.equal(+seen.after, +seen.before + 1);

  const changes = [theme, font, size, theme, size, font, size, theme, font];
  assert.equal(await page.evaluate(changes => {
    trace.steps = [];
    trace.freeze = true;
    window.requests = changes.map(c => window.velme.shell.submit(c).result);
    return window.velme.shell.submit(changes[0]).result;
  }, changes), "overflow");
  await notice(page, "busy");
  await page.waitForFunction(() => !!trace.release);
  await capture(page, "overflow");
  const [held, outcomes, steps] = await page.evaluate(async () => {
    const held = trace.steps.length;
    trace.freeze = false;
    trace.release();
    return [held, await Promise.all(window.requests), trace.steps];
  });
  assert.equal(held, 1);
  assert.deepEqual(outcomes, Array(9).fill("committed"));
  assert.deepEqual(steps.map(([ids]) => ids.kind), changes.map(c => c.kind));
  assert.deepEqual(steps[3][1], { theme: "dark", font: "Courier", size: "20" });
  await isolated(page);
}

// Test admission below the outer digest too, by stamping only the probe Worker's table digest.
async function closure() {
  const bytes = site.files.get(site.shellTable);
  const template = site.files.get(site.shellWorker).toString();
  const effect = await readFile(effectPath);
  assert(JSON.parse(effect).demos[0].source.includes("effects read"));
  const page = await visit();
  await ready(page);
  const altered = change => {
    const table = JSON.parse(bytes);
    change(table.demos[0]);
    return Buffer.from(JSON.stringify(table));
  };
  for (const [bad, error] of [
    [site.files.get(site.stateTable), "malformed_protocol"],
    [altered(d => d.artifacts[0].text += " "), "not_pinned"],
    [altered(d => d.events[0].goal = "SetSize"), "not_pinned"],
    [altered(d => d.lock += "\n"), "not_pinned"],
    [effect, "not_pinned"],
  ]) {
    const hash = createHash("sha256").update(bad).digest("hex");
    site.state.replace.set(site.shellWorker, template.replace(site.manifest.sha256["shell-table.json"], hash));
    site.state.replace.set(site.shellTable, bad);
    const refusal = await page.evaluate(async ([url, wasm, path]) => {
      const worker = new Worker(url, { type: "module", name: "probe" });
      const load = async path => (await fetch(path, { signal: AbortSignal.timeout(3000) })).arrayBuffer();
      const bytes = await load(wasm), table = await load(path);
      return new Promise((resolve, reject) => {
        worker.onerror = () => reject(Error("probe failed"));
        worker.onmessage = ({ data }) => { worker.terminate(); resolve(data.error); };
        worker.postMessage({ op: "init", instance: "1", bytes, table }, [bytes, table]);
      });
    }, [site.shellWorker, site.wasm, site.shellTable]);
    site.state.replace.clear();
    assert.equal(refusal, error);
  }
  await isolated(page);
}

async function lanes() {
  const page = await visit();
  await ready(page);
  await page.locator(".demo-card").first().waitFor();
  assert.equal(await page.locator(".card").count(), site.manifest.gallery.length);
  assert.equal(await page.locator(".demo-card").count(), 2);
  assert.equal(await page.locator(".card, .demo-card").filter({ hasText: /settings/i }).count(), 0);
  assert(!JSON.stringify(site.manifest.gallery).includes("examples/shell"));
  assert.deepEqual(JSON.parse(site.files.get(site.stateTable)).demos.map(d => d.id), ["cart", "form"]);
  await page.locator(".demo-card", { hasText: "cart.velme" }).click();
  const mug = page.locator('[data-target="cart.add:mug"]');
  await mug.click();
  const quantity = n => page.waitForFunction(n => document.body.innerText.includes("Mug × " + n), n);
  await quantity(1);
  const epoch = (await status(page)).epoch;
  for (const [index, role] of ["build", "execution"].entries()) {
    // The locked frame can complete a direct Build with a live port and no provider requests.
    if (role === "build") await grants(page);
    await page.evaluate(role => {
      trace.hold = role;
      if (role === "build") window.velme.setKey("shell-isolation-fixture");
      const c = window.velme;
      window.operation = role === "build"
        ? c.beginBuild(c.committed.frame, { revision: "1", tuple: c.enabledTuples[0].id }, () => "1")
          .then(async result => (await result.approve(window.__grants.pop())).status)
        : c.submit("run", () => true).then(result => JSON.parse(result).status);
    }, role);
    await page.waitForFunction(() => !!trace.resume);
    assert.equal(await page.evaluate(() => trace.operation), role === "build" ? "build" : "inspect");
    if (role === "build") assert(await page.evaluate(() => window.velme.portOpen));
    assert.equal(await submit(page, font), "committed");
    // Cancel an active step to force termination, then substitute the table at restart.
    await page.evaluate(change => {
      const step = window.velme.shell.submit(change);
      step.cancel();
      return step.result;
    }, size).then(result => assert.equal(result, "cancelled"));
    site.state.replace.set(site.shellTable, Buffer.concat([site.files.get(site.shellTable), Buffer.from(" ")]));
    const before = site.hits.filter(path => path === site.shellTable).length;
    assert.equal(await submit(page, size), "superseded");
    site.state.replace.clear();
    assert.equal(site.hits.filter(path => path === site.shellTable).length, before + 1);
    assert.equal((await status(page)).code, "startup");
    await mug.click();
    await quantity(index + 2);
    assert.equal(await page.evaluate(() => { trace.resume(); return window.operation; }), "ok", role);
    assert.equal(await submit(page, theme), "committed");
  }
  const stops = await page.evaluate(() => { trace.dropDemo = true; return trace.demoStops; });
  await mug.click();
  assert(await page.evaluate(() => trace.demoDropped && typeof trace.demoTimeout === "function"));
  await page.evaluate(change => {
    window.velme.shell.submit(change).result.then(result => { trace.duringDemo = result; });
  }, size);
  await page.waitForFunction(() => trace.duringDemo !== undefined);
  assert.equal(await page.evaluate(() => trace.duringDemo), "committed");
  assert.equal(await page.evaluate(() => trace.demoStops), stops);
  await page.evaluate(() => trace.demoTimeout());
  await page.locator(".demo-status", { hasText: "took too long" }).waitFor();
  assert.equal(await page.evaluate(() => trace.demoStops), stops + 1);
  assert((await status(page)).ready);

  await page.evaluate(changes => {
    trace.freeze = true;
    window.work = changes.map(change => window.velme.shell.submit(change).result);
  }, [theme, font]);
  await page.waitForFunction(() => !!trace.release);
  await page.getByRole("button", { name: "Gallery", exact: true }).click();
  await page.locator(".demo-card").first().waitFor();
  await page.locator(".card").first().click();
  await page.getByRole("button", { name: "Gallery", exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => {
    trace.freeze = false;
    trace.release();
    return Promise.all(window.work);
  }), ["committed", "committed"]);
  assert.equal((await status(page)).epoch, epoch);
  assert.deepEqual(JSON.parse((await status(page)).bytes), { theme: "dark", font: "Courier", size: "20" });
  await isolated(page);
}

// Run inside Chromium. Buffer replies until the schedule releases the active step.
function request(worker, message, ms) {
  return new Promise((resolve, reject) => {
    let pending = true;
    function finish(error, result) {
      if (!pending) return;
      pending = false;
      clearTimeout(timer);
      worker.onmessage = worker.onerror = worker.onmessageerror = null;
      if (error) reject(error);
      else resolve(result);
    }
    const timer = setTimeout(() => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => {
        channel.port1.close();
        channel.port2.close();
        finish(Error("unexpected shadow timeout"));
      };
      channel.port2.postMessage(null);
    }, ms);
    worker.onerror = worker.onmessageerror = () => finish(Error("unexpected shadow fault"));
    worker.onmessage = ({ data }) => {
      if (data?.error || !data) return finish(Error("shadow Worker error"));
      if (message.op === "init") return finish(null, data);
      if (data.op !== "step" || !(data.reply instanceof Uint8Array) || !data.reply.length) {
        return finish(Error("malformed shadow reply"));
      }
      finish(null, [...data.reply]);
    };
    try { worker.postMessage(message); } catch (error) { finish(error); }
  });
}

async function lockedShadow() {
  const page = await visit(false, true);
  await ready(page);
  const probes = await page.evaluate(async () => {
    const schedule = window.setTimeout;
    let expire;
    window.setTimeout = callback => { expire = callback; };
    async function probe(data, queued) {
      const worker = { postMessage() {} };
      const result = window.shadowRequest(worker, { op: "step" }, 100);
      if (queued) expire();
      if (data) worker.onmessage?.({ data });
      return Promise.race([
        result.catch(error => error.message),
        new Promise(resolve => schedule(() => resolve("unsettled"), 400))
      ]);
    }
    try {
      return [
        await probe(null, true),
        await probe({ op: "step", error: "malformed" }),
        await probe({ op: "step", reply: [] }),
        await probe({ op: "step", reply: new Uint8Array([1]) }, true)
      ];
    } finally { window.setTimeout = schedule; }
  });
  assert.deepEqual(probes, ["unexpected shadow timeout", "shadow Worker error", "malformed shadow reply", [1]]);
  const identity = await page.evaluate(() => trace.identity);
  const program = { release: site.manifest.release_id, digest: site.manifest.sha256["shell-table.json"] };
  const cases = [];
  await page.evaluate(() => {
    trace.consume = async () => {
      const result = await trace.pending;
      trace.pending = null;
      if (result?.error) throw Error(result.error);
      return result?.reply;
    };
  });
  let starts = 0;
  const goal = {
    program, identity, calls: 0,
    completed(name, schedule) { cases.push({ name, schedule, ...program }); },
    async start(instance) {
      await page.evaluate(({ url, instance }) => {
        if (trace.shadow) throw Error("missing termination");
        trace.shadow = new Worker(url, { type: "module", name: "shell" });
        trace.message = { ...trace.init, instance };
      }, { url: site.origin + site.shellWorker, instance });
      const hello = await page.evaluate(() => window.shadowRequest(trace.shadow, trace.message, 30000));
      assert.deepEqual(hello, { ...identity, instance });
      starts++;
      return hello;
    },
    async stop() {
      await page.evaluate(async () => {
        try {
          // The injected boundary suppresses delivery, never a real transport error.
          await trace.consume();
        } finally {
          trace.shadow.terminate();
          trace.shadow = null;
        }
      });
    },
    async post(bytes) {
      await page.evaluate(async bytes => {
        await trace.consume();
        const message = { op: "step", frame: new Uint8Array(bytes) };
        trace.pending = window.shadowRequest(trace.shadow, message, 100)
          .then(reply => ({ reply }), error => ({ error: error.message }));
      }, [...bytes]);
    },
    async step() {
      const reply = await page.evaluate(() => trace.consume());
      assert(reply, "missing shadow reply");
      this.calls++;
      return new Uint8Array(reply);
    }
  };
  // A suppressed step refusal must not hide a failed post from the next request.
  await page.evaluate(() => {
    trace.shadow = { postMessage() { throw Error("suppressed refusal transport"); }, terminate() {} };
  });
  await goal.post([]);
  await assert.rejects(goal.post([]), /suppressed refusal transport/);
  await goal.stop();
  const before = await page.evaluate(() => [trace.starts, trace.stops]);
  const entries = JSON.parse(await readFile(process.env.VELME_SETTINGS_DOSSIER, "utf8"));
  const domain = [];
  goal.completed("settings", await settingsDomain(goal, domain));
  const parity = await settingsParity(goal, entries, domain);
  await shadow(goal);
  await mutants(goal);
  assert(starts > cases.length);
  assert.deepEqual(await page.evaluate(() => [trace.starts, trace.stops]), before.map(n => n + starts));
  await page.close();
  if (process.env.VELME_SHADOW_EVIDENCE) {
    await writeFile(process.env.VELME_SHADOW_EVIDENCE, JSON.stringify([...cases, parity]), { flag: "wx" });
  }
}

try {
  await lockedShadow();
  await elapsedDeadline();
  await protocol();
  await closure();
  await deadlines(false, true);
  await deadlines(true, false);
  await lanes();
  assert.deepEqual(outside, []);
} finally {
  await browser.close();
  site.server.close();
  clearTimeout(watchdog);
}
