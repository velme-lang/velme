// AC-WEB-06. Interpose only on page delivery and the clock. All four Workers run the staged release.
import { shadow, mutants, settingsDomain, settingsParity, layoutParity, panelParity, selectionParity } from "../../playground/tests/shadow.mjs";
import { frame, sections } from "../../playground/stage1.ts";
import os from "node:os";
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
  // Count fallback announcements even if the notice disappears before the next assertion.
  let announced = false;
  window.fallbackCount = 0;
  new MutationObserver(() => {
    // The footer and active dialog mirror one announcement.
    const regions = document.querySelectorAll('footer [role="status"], dialog[open] [role="status"]');
    const visible = [...regions].some(region => region.textContent.includes("built-in settings"));
    if (visible && !announced) window.fallbackCount++;
    announced = visible;
  }).observe(document, { subtree: true, childList: true, characterData: true, attributeFilter: ["open"] });
  const timers = [];
  const now = performance.now.bind(performance);
  let elapsed = 0;
  performance.now = () => now() + elapsed;
  const schedule = window.setTimeout;
  window.setTimeout = (fn, ms, ...args) => {
    if (window.trace) trace.lastTimer = ms;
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
      if (this.role === "shell") trace.starts++;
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
          if (data.op === "step" && this.warmup) {
            trace.readyAt = now();
            return;
          }
          if (data.op === "step" && trace.breakStep) {
            const mode = trace.breakStep;
            delete trace.breakStep;
            if (mode === "timeout") {
              trace.timeoutMs = trace.stepTimer;
              return event.stopImmediatePropagation();
            }
            if (mode === "worker") data.reply = null;
            if (mode === "refuse") data.reply[data.reply.length - 1] = 32;
          }
          if (data.op === "step" && trace.freeze) {
            event.stopImmediatePropagation();
            const deliver = this.onmessage;
            trace.release = () => deliver(event);
          }
        }
        if (this.role === trace.hold && (this.role !== "build" || trace.operation === (trace.holdOperation ?? "build"))) {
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
          trace.stepTimer = trace.lastTimer;
          trace.postedAt = now();
          const view = new DataView(data.frame.buffer);
          const text = new TextDecoder();
          let at = 0;
          const [header, prior, payload] = [0, 1, 2].map(() => {
            const start = at + 4;
            at = start + view.getUint32(at, true);
            return JSON.parse(text.decode(data.frame.slice(start, at)));
          });
          this.warmup = header.event === "0";
          if (!this.warmup) trace.steps.push([header, prior, payload]);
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
const workerCounts = page => page.evaluate(() => [trace.starts, trace.stops]);
const fallbackCount = page => page.evaluate(() => window.fallbackCount);
const submit = (page, change) => page.evaluate(change => window.velme.shell.submit(change).result, change);
const ready = page => page.waitForFunction(() => window.velme?.shell?.status.ready);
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

const click = (page, name) => page.getByRole("button", { name, exact: true }).click();
const openProject = page => page.locator(".card", { hasText: "double_then_add_one.velme" }).click();

// AC-WEB-11: a premature dialog announcement alongside recovery must trip the counter.
async function checkFallbackCounter() {
  const page = await browser.newPage();
  await page.evaluate(instrument, false);
  await page.setContent('<footer><span role="status"></span></footer><dialog><span role="status">Your previous settings are still active.</span></dialog>');
  await page.evaluate(() => {
    document.querySelector("dialog").showModal();
    document.querySelector("dialog span").append(" Using built-in settings until reload.");
  });
  assert.equal(await fallbackCount(page), 1);
  await page.evaluate(() => {
    document.querySelector("footer span").textContent = "Using built-in settings until reload.";
    document.querySelector("dialog").close();
  });
  assert.equal(await fallbackCount(page), 1);
  await page.close();
}

async function fallback(page) {
  assert.equal(await fallbackCount(page), 0);
  const before = await page.evaluate(() => trace.steps.length);
  await click(page, "Settings");
  const live = page.getByRole("dialog").getByRole("status");
  await live.filter({ hasText: "previous settings" }).waitFor();
  await capture(page, "recovery-dialog");
  assert.equal(await fallbackCount(page), 0);
  await page.getByLabel("Theme").selectOption("light");
  await live.filter({ hasText: "built-in settings" }).waitFor();
  assert.equal(await fallbackCount(page), 1);
  await capture(page, "fallback-dialog");
  await click(page, "Close");
  await notice(page, "built-in");
  assert.equal(await fallbackCount(page), 1);
  assert.equal(await page.locator(".shell").getAttribute("data-theme"), "light");
  assert.equal(await page.evaluate(() => trace.steps.length), before);
  await capture(page, "fallback");
}

async function emptyStorage(page) {
  assert.deepEqual(await page.evaluate(async () =>
    [localStorage.length, sessionStorage.length, (await indexedDB.databases()).length, document.cookie]), [0, 0, 0, ""]);
}

async function suspension(inFlight) {
  const page = await visit();
  await ready(page);
  await openProject(page);
  await click(page, "Settings");
  const select = page.getByLabel("Theme");
  await select.selectOption("dark");
  await page.waitForFunction(() => document.querySelector(".shell").dataset.theme === "dark");
  if (inFlight) {
    await page.evaluate(() => trace.breakStep = "refuse");
    assert.equal(await submit(page, size), "refused");
    await page.evaluate(changes => {
      trace.freeze = true;
      trace.outcomes = [];
      window.pending = changes.map(change => window.velme.shell.submit(change).result.then(result => {
        trace.outcomes.push(result);
      }));
    }, [font, size]);
    await page.waitForFunction(() => !!trace.release);
  }
  const before = await status(page);
  assert.equal(before.failures, Number(inFlight));
  const starts = await page.evaluate(async inFlight => {
    const shell = window.velme.shell;
    trace.themes = [];
    shell.subscribe(settings => trace.themes.push(settings.theme));
    window.dispatchEvent(new PageTransitionEvent("pagehide", { persisted: true }));
    if (inFlight) {
      trace.freeze = false;
      trace.release();
      await Promise.all(window.pending);
    }
    return trace.starts;
  }, inFlight);
  assert.deepEqual(await status(page), { ...before, ready: false, epoch: String(+before.epoch + 1) });
  if (inFlight) assert.deepEqual(await page.evaluate(() => trace.outcomes), ["superseded", "superseded"]);
  await select.selectOption("light");
  await page.waitForFunction(() => trace.themes.length > 1);
  assert.deepEqual(await page.evaluate(() => trace.themes), ["dark", "light"]);
  assert.equal(await page.evaluate(() => trace.starts), starts + 1);
  assert.equal(await page.locator(".shell").getAttribute("data-theme"), "light");
  const after = await status(page);
  assert.equal(+after.generation, +before.generation + 1);
  assert.equal(after.failures, 0);
  await page.close();
}

async function repeatedNotices() {
  const page = await visit();
  await ready(page);
  await openProject(page);
  await page.locator(".cm-content").waitFor();
  const footer = page.locator("footer");
  const captures = process.env.VELME_FOOTER_CAPTURES;
  await page.evaluate(() => {
    const footer = document.querySelector("footer");
    trace.region = footer.querySelector(".shell-notice");
    if (!trace.region || trace.region.textContent) throw Error("missing empty footer status");
    const left = trace.region.previousElementSibling.getBoundingClientRect().right;
    const right = trace.region.nextElementSibling.getBoundingClientRect().left;
    if (right - left !== parseFloat(getComputedStyle(footer).columnGap)) throw Error("empty footer gap");
  });
  if (captures) await footer.screenshot({ path: captures + "/empty.png" });
  await click(page, "Settings");
  await page.getByLabel("Theme").focus();
  await page.evaluate(() => {
    const regions = [trace.region, document.querySelector('dialog[open] [role="status"]')];
    trace.updates = regions.map((region, i) => {
      new MutationObserver(() => {
        if (region.textContent.includes("previous settings")) trace.updates[i]++;
      }).observe(region, { subtree: true, childList: true, characterData: true });
      return 0;
    });
  });
  for (const count of [1, 2]) {
    await page.evaluate(() => trace.breakStep = "refuse");
    assert.equal(await submit(page, theme), "refused");
    assert.deepEqual(await page.evaluate(() => trace.updates), [count, count], "repeated live notice");
    assert(await page.getByLabel("Theme").evaluate(el => el === document.activeElement));
  }
  await click(page, "Close");
  await notice(page, "previous settings");
  if (captures) await footer.screenshot({ path: captures + "/notice.png" });
  assert.equal(await submit(page, theme), "committed");
  assert(await page.evaluate(() => trace.region === document.querySelector('footer .shell-notice[role="status"]') &&
    !trace.region.textContent));
  await page.close();
}

async function reloadWithDefaults(page) {
  await page.reload();
  await ready(page);
  assert.deepEqual(JSON.parse((await status(page)).bytes), { theme: "system", font: "monospace", size: "16" });
  if (!await page.locator(".cm-content").count()) await openProject(page);
}

async function ac_web_12_layout() {
  const page = await visit();
  await ready(page);
  await openProject(page);
  const divider = page.getByRole("slider", { name: "Editor width" });
  await divider.waitFor();
  const count = () => page.evaluate(() => trace.steps.length);
  const check = async (value, steps) => {
    await page.waitForFunction(([value, steps]) =>
      Number(document.querySelector(".divider").value) === value &&
      document.querySelector(".workspace").style.getPropertyValue("--split") === value + "%" &&
      trace.steps.length >= steps, [value, steps]);
    assert.equal(await count(), steps);
  };
  const shot = async (name, target = page) => {
    const dir = process.env.VELME_LAYOUT_CAPTURES;
    if (dir) await target.screenshot({ path: dir + "/" + name + ".png" });
  };
  const drag = async percent => {
    const box = await divider.boundingBox();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(page.viewportSize().width * percent / 100, box.y + box.height / 2, { steps: 18 });
  };
  await check(55, 0);
  await drag(90);
  await check(70, 0);
  await shot("drag");
  await page.mouse.up();
  await check(70, 1);
  await drag(10);
  await check(30, 1);
  await divider.dispatchEvent("pointercancel", { pointerId: 1 });
  await page.mouse.up();
  await check(30, 2);
  await divider.focus();
  for (let i = 0; i < 6; i++) await page.keyboard.down("ArrowRight");
  await check(36, 2);
  await shot("keyboard");
  await page.keyboard.up("ArrowRight");
  await check(36, 3);
  await page.keyboard.down("ArrowRight");
  await divider.blur();
  await page.keyboard.up("ArrowRight");
  await check(37, 4);
  await page.waitForFunction(() => window.velme.shell.layout.diagnostics.generation === "4");
  await click(page, "Reset");
  await click(page, "Reset this file");
  await check(37, 4);
  const hold = mode => page.evaluate(mode => {
    trace.freeze = true;
    trace.breakStep = mode;
    delete trace.release;
  }, mode);
  const deliver = async () => {
    await page.waitForFunction(() => !!trace.release);
    await page.evaluate(() => { trace.freeze = false; trace.release(); });
  };
  await page.locator(".cm-content").waitFor();
  await divider.focus();
  await page.keyboard.down("ArrowRight");
  await check(38, 4);
  await page.evaluate(() => window.velme.shell.reset());
  await page.keyboard.up("ArrowRight");
  await check(37, 4);
  await hold("refuse");
  await divider.press("ArrowRight");
  await page.keyboard.down("ArrowRight");
  await check(39, 5);
  await deliver();
  await notice(page, "previous layout");
  await check(39, 5);
  await page.keyboard.up("ArrowRight");
  await check(39, 6);
  await page.waitForFunction(() => window.velme.shell.layout.diagnostics.generation === "5");
  await hold();
  await divider.press("ArrowRight");
  await divider.press("ArrowRight");
  await check(41, 7);
  await page.locator(".cm-content").press("End");
  await page.keyboard.type(" ");
  await page.locator(".title", { hasText: "modified" }).waitFor();
  await click(page, "Check");
  await page.getByRole("heading", { name: "No problems" }).waitFor();
  await check(41, 7);
  await shot("held");
  await page.evaluate(() => { trace.breakStep = "refuse"; });
  await deliver();
  await check(40, 8);
  await notice(page, "previous layout");
  await shot("refused");
  for (const [i, code] of ["worker", "refuse"].entries()) {
    await page.evaluate(code => trace.breakStep = code, code);
    await divider.press("ArrowRight");
    await check(40, 9 + i);
    assert.equal(await page.evaluate(() => window.velme.shell.layout.diagnostics.failures), 2 + i);
  }
  assert.equal(await page.getByText(/built-in layout/).count(), 0);
  await divider.press("ArrowRight");
  await notice(page, "built-in layout");
  await check(41, 10);
  await shot("fallback");
  await page.close();
  const idle = await visit();
  await ready(idle);
  await openProject(idle);
  await idle.locator(".cm-content").waitFor();
  const handle = idle.locator(".divider");
  await idle.evaluate(() => { trace.freeze = true; trace.breakStep = "refuse"; });
  await handle.press("End");
  await idle.waitForFunction(() => !!trace.release);
  await handle.press("ArrowRight");
  await handle.hover();
  await idle.mouse.down();
  await idle.evaluate(() => { trace.freeze = false; trace.release(); });
  await notice(idle, "previous layout");
  await idle.mouse.up();
  assert.equal(await handle.inputValue(), "55");
  assert.equal(await idle.evaluate(() => trace.steps.length), 1);
  await idle.close();

  const busy = await visit();
  await ready(busy);
  await openProject(busy);
  await busy.locator(".cm-content").waitFor();
  const slider = busy.locator(".divider");
  await slider.focus();
  for (const modifier of ["metaKey", "ctrlKey", "altKey"]) {
    assert.equal(await slider.evaluate((el, name) => el.dispatchEvent(new KeyboardEvent("keydown",
      { key: "ArrowLeft", [name]: true, cancelable: true, bubbles: true })), modifier), false);
  }
  await busy.keyboard.down("ArrowRight");
  const box = await slider.boundingBox();
  await busy.mouse.move(box.x + box.width / 2, box.y + 5);
  await busy.mouse.down();
  await busy.keyboard.up("ArrowRight");
  await busy.waitForFunction(() => window.velme.shell.layout.diagnostics.generation === "1");
  await busy.mouse.move(busy.viewportSize().width / 2, box.y + 5);
  await slider.evaluate(el => el.releasePointerCapture(1));
  await busy.mouse.move(box.x, box.y + 5);
  await busy.waitForFunction(() => window.velme.shell.layout.diagnostics.generation === "2");
  await busy.mouse.up();
  assert.equal(await slider.inputValue(), "50");
  await busy.evaluate(() => {
    trace.freeze = true;
    for (let i = 0; i < 9; i++) void window.velme.shell.layout.submit(50);
  });
  await slider.press("ArrowRight");
  await notice(busy, "Layout is busy");
  await shot("busy", busy);
  assert.equal(await slider.inputValue(), "50");
  assert.equal(await busy.evaluate(() => trace.steps.length), 3);
  await busy.evaluate(() => window.velme.shell.reset());
  await busy.close();
  for (const persisted of [true, false]) {
    const other = await visit();
    await ready(other);
    await openProject(other);
    await other.locator(".cm-content").waitFor();
    await other.locator(".divider").focus();
    await other.keyboard.down("ArrowRight");
    assert.equal(await other.locator(".divider").inputValue(), "56");
    assert.equal(await other.evaluate(() => trace.steps.length), 0);
    await other.evaluate(persisted => window.dispatchEvent(new PageTransitionEvent("pagehide", { persisted })), persisted);
    await other.keyboard.up("ArrowRight");
    assert.equal(await other.locator(".divider").inputValue(), "55");
    assert.equal(await other.evaluate(() => trace.steps.length), 0);
    await other.close();
  }
}

// AC-WEB-13. Hold a selection's reply across every host-required move of D-366, made before it and after it.
async function ac_web_13_panel(width) {
  const phone = width < 768;
  const first = phone ? "Code" : "Check";
  const message = "Panel wasn't changed. Your previous panel is open again.";
  const both = "Layout wasn't changed. Your previous layout is still active. " + message;
  const card = site.manifest.gallery.find(card => card.source.endsWith("double_then_add_one.velme"));
  const example = site.files.get("/assets/gallery-" + card.sha256[card.source] + ".txt").toString();
  let page;
  const button = (name, scope = page) => scope.getByRole("button", { name, exact: true });
  const tab = name => page.locator("#tab-" + name);
  const shot = async name => {
    const dir = process.env.VELME_PANEL_CAPTURES;
    if (dir) await page.screenshot({ path: dir + "/" + width + "-" + name + ".png" });
  };
  const diagnostics = () => page.evaluate(() => window.velme.shell.panel.diagnostics);
  const stored = async () => JSON.parse((await diagnostics()).bytes).selected;
  const steps = () => page.evaluate(() => trace.steps.filter(([header]) => header.demo === "panel").map(([, , { value }]) => value));
  const shown = () => page.evaluate(() => {
    const active = document.activeElement;
    return {
      selected: [...document.querySelectorAll('[role=tab][aria-selected="true"]')].map(el => el.textContent),
      tabbable: [...document.querySelectorAll('[role=tab][tabindex="0"]')].map(el => el.textContent),
      panels: [...document.querySelectorAll("[role=tabpanel]")].filter(el => el.checkVisibility()).map(el => el.getAttribute("aria-labelledby")),
      focus: active === document.body ? "body" : active.id || active.className || active.tagName, notices: trace.notices,
    };
  });
  async function shows(name, context) {
    const { selected, tabbable, panels } = await shown();
    assert.deepEqual([selected, tabbable, panels], [[name], [name], ["tab-" + name]], context);
  }
  const hold = mode => page.evaluate(mode => {
    trace.freeze = true;
    trace.breakStep = mode;
    delete trace.release;
  }, mode);
  // Return once every submission has settled and the page has rendered the outcome.
  async function deliver(mode) {
    await page.waitForFunction(() => !!trace.release);
    await page.evaluate(async mode => {
      trace.breakStep = mode;
      trace.freeze = false;
      trace.release();
      delete trace.release;
      await new Promise(resolve => setTimeout(resolve, 20));
    }, mode);
  }
  // The click and its first rendered frame, before any reply can arrive.
  const press = name => page.evaluate(async name => {
    document.getElementById("tab-" + name).click();
    await Promise.resolve();
    await Promise.resolve();
    return document.getElementById("tab-" + name).getAttribute("aria-selected");
  }, name);
  async function source(text) {
    const editor = page.locator(".cm-content");
    await editor.click();
    await page.keyboard.press("ControlOrMeta+A");
    await page.keyboard.insertText(text);
  }
  async function menu(name) {
    if (page.viewportSize().width < 768) await button("More").click();
    await button(name).click();
  }
  async function start() {
    await page?.close();
    page = await visit();
    await page.setViewportSize({ width, height: phone ? 844 : 900 });
    await ready(page);
    await page.evaluate(() => {
      trace.notices = 0;
      const region = document.querySelector(".shell-notice");
      new MutationObserver(() => { if (region.textContent.includes("Panel wasn't")) trace.notices++; })
        .observe(region, { subtree: true, childList: true, characterData: true });
    });
    await openProject(page);
    await page.locator(".cm-content").waitFor();
    await button("Got it").click();
    await shows(first, "open");
  }

  await start();
  // Immediate state, one submission and one commit.
  await hold();
  assert.equal(await press("Trace"), "true", "the tab waits for its reply");
  await shows("Trace", "held click");
  assert.deepEqual([await stored(), await steps()], ["Check", ["Trace"]]);
  await shot("held");
  await deliver();
  await shows("Trace", "committed click");
  assert.deepEqual([await stored(), (await diagnostics()).generation], ["Trace", "1"]);
  // The stored tab submits nothing. The same tab under a requirement does.
  await tab("Trace").click();
  assert.deepEqual(await steps(), ["Trace"]);

  // A held key previews every tab and submits the last one, at key-up or on blur.
  await tab("Trace").focus();
  for (let i = 0; i < 3; i++) await page.keyboard.down("ArrowLeft");
  const wrapped = phone ? "Code" : "Preview";
  await shows(wrapped, "held key");
  assert.equal((await shown()).focus, "tab-" + wrapped);
  assert.deepEqual(await steps(), ["Trace"]);
  await shot("held-key");
  await page.keyboard.up("ArrowLeft");
  await page.waitForFunction(() => window.velme.shell.panel.diagnostics.generation === "2");
  assert.deepEqual(await steps(), ["Trace", wrapped]);
  await page.keyboard.down("Home");
  await page.keyboard.down("ArrowRight");
  await button("Run").focus();
  await page.waitForFunction(() => window.velme.shell.panel.diagnostics.generation === "3");
  await page.keyboard.up("ArrowRight");
  await page.keyboard.up("Home");
  const second = phone ? "Check" : "Run";
  assert.deepEqual(await steps(), ["Trace", wrapped, second], "blur submits once");
  await tab(second).press("End");
  await page.waitForFunction(() => window.velme.shell.panel.diagnostics.generation === "4");
  await shows("Preview", "single key");

  // Every host move. The later action shows, and each selection commits once.
  const open = async () => {
    await button("Gallery").click();
    await openProject(page);
    await page.locator(".cm-content").waitFor();
  };
  const demo = async () => {
    await button("Gallery").click();
    await page.locator(".demo-card", { hasText: "cart.velme" }).click();
    await page.locator('[data-target="cart.add:mug"]').waitFor();
  };
  const run = async () => {
    await button("Run").click();
    await page.getByRole("status").filter({ hasText: "Run finished" }).waitFor();
  };
  const check = async () => {
    await page.keyboard.press("ControlOrMeta+Shift+Enter");
    await page.getByRole("status").filter({ hasText: "Check · problems found" }).waitFor();
  };
  const jump = async () => {
    await page.keyboard.press("F8");
    await page.waitForFunction(() => document.querySelector("#code").contains(document.activeElement));
  };
  const reset = async () => {
    await menu("Reset");
    await button("Reset this file").click();
  };
  const paste = async () => {
    await menu("Build");
    await button("Paste prompt").click();
    await page.getByLabel("Assistant reply").waitFor();
  };
  const build = async () => {
    await paste();
    await page.getByLabel("Assistant reply").fill(JSON.stringify({ body: "return x * 2" }));
    await button("Verify reply").click();
    await button("Revert to previous lock").waitFor();
  };
  const broken = async () => {
    if (phone) await tab("Code").click();
    await source("bad");
    await page.getByRole("status").filter({ hasText: "Edited" }).waitFor();
    await page.getByRole("status").filter({ hasText: "Check · problems found" }).waitFor();
  };
  const fresh = async () => {
    await reset();
    if (phone) await tab("Code").click();
  };
  const unbuilt = async () => {
    await fresh();
    await page.locator(".cm-content").filter({ hasText: "Multiply" }).waitFor();
    await source(example.replace("Multiply", "Please multiply"));
  };
  const moves = [["open", open, first], ["demo", demo, "Preview"], ["run", run, "Run", open], ["check", check, "Check", broken],
    ...(phone ? [["jump", jump, "Code", broken]] : []), ["build", build, "Lock", unbuilt]];
  for (const [name, move, target, prepare] of moves) {
    if (prepare) await prepare();
    if (await stored() !== "Preview") {
      await tab("Preview").click();
      await page.waitForFunction(() => JSON.parse(window.velme.shell.panel.diagnostics.bytes).selected === "Preview");
    }
    const { generation } = await diagnostics();
    await hold();
    await tab("Trace").click();
    await move();
    assert.equal((await diagnostics()).failures, 0, name + " counts no failure");
    await shows(target, name + " after a held selection");
    assert.equal(await stored(), "Preview", name);
    if (name === "check" || name === "build") await shot(name + "-after");
    await deliver();
    await shows(target, name + " after the late commit");
    assert.equal(await stored(), "Trace", name);
    await hold();
    await tab("Trace").click();
    await shows("Trace", name + " before a held selection");
    await deliver();
    await shows("Trace", name + " before the commit");
    assert.equal((await diagnostics()).generation, String(+generation + 2), name + " commits each selection once");
  }
  assert.equal((await shown()).notices, 0, "a host move is silent");

  // Reset supersedes the selection silently and keeps the stored tab underneath. A held key is abandoned too.
  await start();
  await tab("Lock").click();
  await page.waitForFunction(() => window.velme.shell.panel.diagnostics.generation === "1");
  await hold();
  await tab("Trace").click();
  await reset();
  await shows(first, "reset over a held selection");
  await page.evaluate(() => { trace.freeze = false; trace.release?.(); });
  assert.deepEqual([await stored(), (await shown()).notices], ["Lock", 0]);
  await tab(first).focus();
  await page.keyboard.down("ArrowRight");
  const before = (await steps()).length;
  await page.evaluate(() => window.velme.shell.reset());
  await page.keyboard.up("ArrowRight");
  await shows(first, "suspended key");
  assert.equal((await steps()).length, before);
  await tab("Lock").click();
  await page.waitForFunction(() => window.velme.shell.panel.diagnostics.generation === "2");
  await shows("Lock", "the stored tab replaces the requirement");

  // A failed latest selection returns with one notice, and focus never falls to the body.
  await hold("refuse");
  await tab("Run").click();
  await page.getByRole("button", { name: "JSON", exact: true }).click();
  await page.getByLabel("Input (JSON)").focus();
  await deliver();
  await shows("Lock", "refused");
  assert.deepEqual([(await shown()).focus, (await shown()).notices, await stored()], ["tab-Lock", 1, "Lock"]);
  await notice(page, message);
  await shot("refused");
  // An older failure never moves a newer selection, and commits clear the notice.
  await hold("refuse");
  await tab("Run").click();
  await tab("Trace").click();
  await deliver();
  await shows("Trace", "newer selection");
  await page.waitForFunction(() => JSON.parse(window.velme.shell.panel.diagnostics.bytes).selected === "Trace");
  assert.equal((await shown()).notices, 1, "a replaced selection says nothing");
  await page.waitForFunction(() => !document.querySelector(".shell-notice").textContent);
  // A fault supersedes the waiting latest selection.
  await hold("worker");
  await page.evaluate(() => { void window.velme.shell.layout.submit(55); });
  await tab("Run").click();
  await page.getByRole("button", { name: "JSON", exact: true }).click();
  await page.getByLabel("Input (JSON)").focus();
  await deliver();
  await shows("Trace", "superseded by a fault");
  assert.deepEqual([(await shown()).focus, (await shown()).notices, (await diagnostics()).failures], ["tab-Trace", 2, 0]);
  await notice(page, both);
  await shot("both-failed");
  await tab("Lock").click();
  await page.waitForFunction(() => JSON.parse(window.velme.shell.panel.diagnostics.bytes).selected === "Lock");
  await hold();
  await page.evaluate(() => { for (let i = 0; i < 9; i++) void window.velme.shell.layout.submit(55); });
  const count = (await steps()).length;
  await tab("Run").focus();
  await tab("Run").click();
  await page.waitForFunction(() => trace.notices === 3);
  await shows("Lock", "overflow");
  assert.notEqual((await shown()).focus, "body");
  await notice(page, message);
  await shot("overflow");
  await deliver();
  assert.equal((await steps()).length, count, "an overflowed selection posts no step");

  // A tab that finds the lane full of tabs returns to the newest one still waiting, and no older commit moves the pane.
  assert.equal(await page.evaluate(() => window.velme.shell.layout.submit(55)), "committed", "the lane is empty again");
  const { generation, bytes } = await diagnostics();
  await hold();
  await page.evaluate(() => {
    trace.moves = [];
    const tabs = document.querySelector("[role=tablist]");
    new MutationObserver(() => trace.moves.push(tabs.querySelector('[aria-selected="true"]').textContent))
      .observe(tabs, { subtree: true, attributeFilter: ["aria-selected"] });
  });
  const clicks = ["Run", "Trace", "Lock", "Run", "Trace", "Lock", "Run", "Lock", "Trace"];
  for (const name of [...clicks, "Preview"]) await tab(name).click();
  await page.waitForFunction(() => trace.notices === 4);
  await shows("Trace", "overflow with tabs waiting");
  assert.equal((await diagnostics()).bytes, bytes, "no waiting tab has committed");
  assert.deepEqual(await page.evaluate(() => trace.moves.splice(0)), [...clicks, "Preview", "Trace"]);
  await notice(page, message);
  await shot("overflow-tabs");
  await deliver();
  await page.waitForFunction(g => window.velme.shell.panel.diagnostics.generation === g, String(+generation + clicks.length));
  await shows("Trace", "every waiting tab committed");
  assert.deepEqual(await page.evaluate(() => trace.moves), [], "an older commit never moves the pane");
  assert.deepEqual([await stored(), (await steps()).slice(count)], ["Trace", clicks]);
  await notice(page, message);
  // The stored tab again posts nothing, and the old failure no longer describes the screen.
  await tab("Trace").click();
  await page.waitForFunction(() => !document.querySelector(".shell-notice").textContent);
  assert.equal((await steps()).length, count + clicks.length);
  await tab("Lock").click();
  await page.waitForFunction(() => JSON.parse(window.velme.shell.panel.diagnostics.bytes).selected === "Lock");

  // Three failures in a row, then the announced path on the next action only.
  for (const code of ["refuse", "worker", "refuse"]) {
    await page.waitForFunction(() => !trace.steps.length || window.velme.shell.status.ready);
    await page.evaluate(code => { trace.breakStep = code; }, code);
    const { notices } = await shown();
    await tab("Run").click();
    await page.waitForFunction(n => trace.notices === n + 1, notices);
    await shows("Lock", code);
    if (code === "worker") assert.equal(await submit(page, theme), "committed", "Settings restarts the Worker");
  }
  assert.equal((await diagnostics()).disabled, true);
  assert.equal(await page.getByText(/built-in tabs/).count(), 0);
  const posted = (await steps()).length;
  await tab("Run").click();
  await shows("Run", "fallback");
  await notice(page, "Using built-in tabs until reload.");
  await shot("fallback");
  assert.deepEqual([(await steps()).length, await stored()], [posted, "Run"]);
  assert.equal(await submit(page, font), "committed");
  assert.equal(await page.evaluate(() => window.velme.shell.layout.submit(55)), "committed");

  // A click while Run is queued cancels that press's move at once, even though the selection fails later.
  await start();
  await page.evaluate(() => { trace.hold = "build"; trace.holdOperation = "check"; });
  await menu("Check");
  await page.waitForFunction(() => !!trace.resume);
  await button("Run").click();
  await shows(first, "queued Run");
  await hold("refuse");
  await tab("Trace").click();
  await page.evaluate(() => trace.resume());
  await page.getByRole("status").filter({ hasText: "Run finished" }).waitFor();
  await shows("Trace", "the Run starts before the reply");
  await deliver();
  await shows(first, "still cancelled after the failure");
  await run();
  await shows("Run", "the next press moves");

  // An automatic check leaves an uncommitted Code alone and moves any other uncommitted tab.
  for (const target of phone ? ["Code", "Trace"] : ["Trace"]) {
    await fresh();
    await source("bad " + target);
    await page.evaluate(() => { trace.hold = "build"; trace.holdOperation = "check"; });
    await page.waitForFunction(() => !!trace.resume);
    if (target === "Code") {
      await tab("Lock").click();
      await page.waitForFunction(() => JSON.parse(window.velme.shell.panel.diagnostics.bytes).selected === "Lock");
    }
    await hold();
    await tab(target).click();
    await page.evaluate(() => trace.resume());
    await page.getByRole("status").filter({ hasText: "Check · problems found" }).waitFor();
    await shows(target === "Code" ? "Code" : "Check", "automatic check over " + target);
    await deliver();
    await shows(target === "Code" ? "Code" : "Check", "automatic check, late " + target);
  }

  // A tall consent can squeeze Code to no height, which still leaves it to a screen reader. Only `hidden` removes it.
  const concealed = code => code.evaluate(el => el.hidden);
  // Consent never shares a phone screen with Code, whichever earlier selection commits or fails late.
  for (const [picks, mode] of phone ? [[["Trace", "Code"]], [["Code", "Trace"], "refuse"], [["Trace"], "refuse"], [["Code"]]] : []) {
    await start();
    await source(example.replace("Multiply", "Please multiply"));
    await page.getByRole("status").filter({ hasText: /Check( · problems found| finished)/ }).waitFor();
    await shows("Code", "automatic check on Code");
    if (picks[0] === "Code") {
      await tab("Lock").click();
      await page.waitForFunction(() => window.velme.shell.panel.diagnostics.generation === "1");
    }
    await hold(picks.length === 1 ? mode : undefined);
    for (const name of picks) await tab(name).click();
    await paste();
    const code = page.locator("#code");
    const consent = page.getByRole("region", { name: "Paste build" });
    assert.equal(await concealed(code), true);
    // The mode breaks the last selection, so the first one commits under the consent text.
    await deliver(picks.length > 1 ? mode : undefined);
    await page.waitForFunction(n => trace.steps.length === n, picks.length + Number(picks[0] === "Code"));
    await page.waitForFunction(() => window.velme.shell.panel.diagnostics.ready);
    assert(await consent.isVisible());
    assert.equal(await concealed(code), true, "late " + picks);
    assert.equal((await shown()).notices, 0);
    if (picks.length === 1 && !mode) await shot("paste-late");
    await button("Cancel", consent).click();
    await shows("Lock", "paste cancelled");
  }

  // A wide page narrowed during consent hides Code even while the host requires it, and a diagnostic jump then does nothing.
  for (const warned of phone ? [false, true] : []) {
    await start();
    const code = page.locator("#code");
    // The page's own phone layout follows the media query a frame after the resize.
    const resize = async (width, role) => {
      await page.setViewportSize({ width, height: 844 });
      await page.waitForFunction(role => document.querySelector("#code").getAttribute("role") === role, role);
    };
    await resize(1440, "region");
    // The naming warning is a diagnostic to jump to that still lets the build start.
    const unbuilt = example.replace("Multiply", "Please multiply");
    await source(warned ? unbuilt.replaceAll("doubled", "Doubled") : unbuilt);
    await page.getByRole("status").filter({ hasText: "Check finished" }).waitFor();
    if (warned) {
      await tab("Trace").click();
      await page.waitForFunction(() => window.velme.shell.panel.diagnostics.generation === "1");
    }
    await paste();
    assert(await code.isVisible(), "a wide page keeps Code beside consent");
    await resize(width, "tabpanel");
    assert(await page.getByRole("region", { name: "Paste build" }).isVisible());
    assert.equal(await concealed(code), true, "narrowed during consent");
    await shot("paste-narrowed");
    if (warned) {
      await page.getByLabel("Assistant reply").focus();
      for (const key of ["F8", "Shift+F8"]) {
        await page.keyboard.press(key);
        await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 20)));
        assert.equal(await concealed(code), true, key);
        assert(await page.getByLabel("Assistant reply").evaluate(el => el === document.activeElement), key + " keeps the focus");
      }
    }
    await button("Cancel", page.getByRole("region", { name: "Paste build" })).click();
    await shows(warned ? "Trace" : "Code", "consent changes no requirement");
    if (warned) {
      await page.keyboard.press("F8");
      await shows("Code", "a jump works again after consent");
    }
  }
  await page.close();
}

async function ac_web_11() {
  await suspension(false);
  await suspension(true);
  const page = await visit();
  await ready(page);
  await openProject(page);
  await page.locator(".cm-content").waitFor();
  // Exercise the live Font selector and reload before any reset can clear storage.
  await page.evaluate(() => {
    trace.fonts = [];
    window.velme.shell.subscribe(value => trace.fonts.push(value.font));
  });
  await click(page, "Settings");
  await page.getByRole("combobox", { name: "Font", exact: true }).selectOption("Courier");
  await page.waitForFunction(() => trace.fonts.length === 2);
  assert.deepEqual(await page.evaluate(() => trace.fonts), ["monospace", "Courier"]);
  assert.deepEqual(await page.evaluate(() => trace.steps.map(([event]) => event.kind)), ["set_font"]);
  assert.match(await page.locator(".cm-content").evaluate(el => getComputedStyle(el).fontFamily), /Courier/);
  await emptyStorage(page);
  await reloadWithDefaults(page);
  await page.evaluate(() => {
    trace.publications = [];
    window.velme.shell.subscribe(value => trace.publications.push(value));
  });
  const count = () => page.evaluate(() => trace.publications.length);
  const hold = async changes => {
    await page.evaluate(changes => {
      trace.freeze = true;
      delete trace.release;
      window.pending = changes.map(c => window.velme.shell.submit(c).result);
    }, changes);
    await page.waitForFunction(() => !!trace.release);
  };
  const deliver = () => page.evaluate(() => {
    trace.freeze = false;
    trace.release();
    return Promise.all(window.pending);
  });
  for (const [change, action] of [[theme, () => click(page, "Gallery")], [font, () => openProject(page)]]) {
    const before = await count();
    await hold([change]);
    await action();
    await page.locator(change === theme ? ".card" : ".cm-content").first().waitFor();
    assert.equal(await count(), before);
    assert.deepEqual(await deliver(), ["committed"]);
    assert.equal(await count(), before + 1);
  }
  await click(page, "Settings");
  await capture(page, "settings");
  const base = "https://github.com/velme-lang/velme/blob/" + (process.env.VELME_RELEASE_TAG || "main") + "/examples/shell/";
  assert.deepEqual(await page.locator("dialog a").evaluateAll(nodes => nodes.map(a => a.href)),
    [base + "settings.velme", base + "velme.lock"]);
  await page.evaluate(() => { trace.freeze = true; delete trace.release; });
  await page.getByLabel("Theme").selectOption("light");
  await page.getByLabel("Font size").selectOption("20");
  await click(page, "Close");
  await page.locator(".cm-content").press("End");
  await page.keyboard.type(" ");
  await page.locator(".title", { hasText: "modified" }).waitFor();
  await page.waitForFunction(() => !!trace.release);
  assert.equal(await count(), 3);
  await deliver();
  await page.waitForFunction(() => trace.publications.length === 5);
  const prior = { theme: "light", font: "Courier", size: "20" };
  assert.deepEqual(JSON.parse((await status(page)).bytes), prior);
  await emptyStorage(page);
  const reset = async () => {
    await click(page, "Reset");
    await click(page, "Reset project to the gallery original");
  };
  await hold([theme, size]);
  await reset();
  assert.deepEqual(await deliver(), ["superseded", "superseded"]);
  assert.equal(await count(), 5);
  // An unchanged file still fences both outstanding and queued settings.
  await hold([theme, size]);
  await click(page, "Reset");
  const epoch = (await status(page)).epoch;
  await click(page, "Reset this file");
  assert.equal((await status(page)).epoch, String(Number(epoch) + 1));
  assert.deepEqual(await deliver(), ["superseded", "superseded"]);
  assert.equal(await count(), 5);
  for (const code of ["timeout", "worker"]) {
    await page.evaluate(code => trace.breakStep = code, code);
    const before = await count();
    const [, stops] = await workerCounts(page);
    assert.equal(await submit(page, theme), "failed");
    const [starts, retired] = await workerCounts(page);
    assert.equal(retired, stops + 1);
    await notice(page, "previous settings");
    assert.equal((await status(page)).code, code);
    assert.equal((await status(page)).failures, 1);
    assert.deepEqual(JSON.parse((await status(page)).bytes), prior);
    assert.equal(await count(), before);
    assert.equal(await submit(page, size), "committed");
    assert.deepEqual(await workerCounts(page), [starts + 1, retired]);
    assert.deepEqual(await page.evaluate(() => trace.steps.at(-1)[1]), prior);
    assert.equal(await count(), before + 1);
    assert.equal((await status(page)).failures, 0);
  }
  assert.equal(await page.evaluate(() => trace.timeoutMs), 100);
  for (let i = 1; i <= 3; i++) {
    await page.evaluate(() => trace.breakStep = "refuse");
    const waiting = i === 3 ? 8 : 0;
    await hold([font]);
    await page.evaluate(changes => {
      for (const change of changes) window.pending.push(window.velme.shell.submit(change).result);
    }, Array(waiting).fill(size));
    assert.deepEqual(await deliver(), ["refused", ...Array(waiting).fill("superseded")]);
    assert.equal((await status(page)).code, "refused_commit");
    assert.equal((await status(page)).failures, i);
    assert.equal(await count(), 7);
    if (!waiting) await reset();
  }
  await fallback(page);
  assert.equal(await count(), 8);
  // Exercise the header controls after disablement, including a locked Build.
  for (const [operation, heading] of [["Check", "No problems"], ["Run", "Run finished"]]) {
    await click(page, operation);
    await page.getByRole("heading", { name: heading }).waitFor();
  }
  await click(page, "Build");
  await page.getByLabel("API key").fill("fixture-only");
  await click(page, "Use key");
  await click(page, "Approve and Build");
  await notice(page, "Build finished");
  assert.deepEqual(await page.evaluate(() => window.velme.summaries), []);
  await emptyStorage(page);
  await reloadWithDefaults(page);
  await click(page, "Settings");
  assert.deepEqual(await page.locator("dialog select").evaluateAll(nodes => nodes.map(el => el.value)),
    ["system", "monospace", "16"]);
  await click(page, "Close");
  if (process.env.VELME_SHELL_LATENCY) {
    const cases = JSON.parse(await readFile(process.env.VELME_SETTINGS_DOSSIER, "utf8")).slice(0, 1000);
    const firsts = [], layoutFirsts = [], panelFirsts = [], selectionFirsts = [];
    for (let i = 0; i < 10; i++) {
      if (i) {
        await page.reload();
        await ready(page);
      }
      firsts.push(await page.evaluate(async change => {
        const start = performance.now();
        if (await window.velme.shell.submit(change).result !== "committed") throw Error("Settings first step");
        return performance.now() - start;
      }, theme));
      layoutFirsts.push(await page.evaluate(async () => {
        const start = performance.now();
        if (await window.velme.shell.layout.submit(55) !== "committed") throw Error("Layout first step");
        return performance.now() - start;
      }));
      panelFirsts.push(await page.evaluate(async () => {
        const start = performance.now();
        if (await window.velme.shell.panel.submit("Check", "0") !== "committed") throw Error("Panel first step");
        return performance.now() - start;
      }));
      selectionFirsts.push(await page.evaluate(async () => {
        const start = performance.now();
        if (await window.velme.shell.selection.submit("s1") !== "committed") throw Error("Selection first step");
        return performance.now() - start;
      }));
    }
    const measure = changes => page.evaluate(async changes => {
      const shell = window.velme.shell;
      const times = [];
      for (const change of [...changes.slice(0, 100), ...changes]) {
        const start = performance.now();
        const result = typeof change === "number" ? shell.layout.submit(change) :
          typeof change === "string" ? /^s\d/.test(change) ? shell.selection.submit(change) : shell.panel.submit(change, "0") : shell.submit(change).result;
        if (await result !== "committed") throw Error("Shell latency step");
        times.push(performance.now() - start);
      }
      const sorted = times.slice(100).sort((a, b) => a - b);
      return { events: sorted.length, warmup: 100, p50: sorted[499], p95: sorted[949], p99: sorted[989],
        max: sorted.at(-1) };
    }, changes);
    const layout = await measure(Array.from({ length: 1000 }, (_, i) => i % 101));
    layout.first_after_start = { enforced: false, starts: layoutFirsts.length, max: Math.max(...layoutFirsts) };
    const panel = await measure(Array.from({ length: 1000 }, (_, i) => ["Code", "Check", "Run", "Trace", "Lock", "Preview"][i % 6]));
    panel.first_after_start = { enforced: false, starts: panelFirsts.length, max: Math.max(...panelFirsts) };
    const selection = await measure(Array.from({ length: 1000 }, (_, i) => "s" + (2n ** 64n - 1n - BigInt(i))));
    selection.first_after_start = { enforced: false, starts: selectionFirsts.length, max: Math.max(...selectionFirsts) };
    const settings = await measure(cases.map(({ kind, payload }) => ({ kind, value: JSON.parse(payload).value })));
    // R-WEB-03. Sample separately from the timed corpus. Two frames allow a paint after commit.
    settings.informational = await page.evaluate(async ({ paths, theme, font }) => {
      const assets = paths.map(path => {
        const url = new URL(path, location.href).href;
        const asset = performance.getEntriesByName(url, "resource")[0];
        if (!asset?.responseEnd) throw Error("missing Settings download timing " + path);
        return asset;
      });
      const shell = window.velme.shell;
      const first = shell.submit(theme);
      const queuedAt = performance.now();
      const second = shell.submit(font);
      if (await first.result !== "committed" || await second.result !== "committed" || trace.postedAt < queuedAt) {
        throw Error("missing Settings queue timing");
      }
      const committedAt = performance.now();
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      return {
        download: Math.max(...assets.map(a => a.responseEnd)) - Math.min(...assets.map(a => a.startTime)),
        shell_readiness: trace.readyAt,
        queue_wait: trace.postedAt - queuedAt,
        paint: performance.now() - committedAt,
      };
    }, { paths: [site.wasm, site.shellTable, site.shellWorker], theme, font });
    settings.first_after_start = { enforced: false, starts: firsts.length, max: Math.max(...firsts) };
    await writeFile(process.env.VELME_SHELL_LATENCY, JSON.stringify({
      label: "Settings round trip in ms", chromium: browser.version(), cpu: os.cpus()[0].model,
      os: os.platform(), arch: os.arch(), demos: { settings, layout, panel, selection },
    }), { flag: "wx" });
  }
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
  await openProject(page);
  await fallback(page);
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

// Sample live linear memories through Chromium, without modifying any Worker entry.
const memory = {};
async function memorySample(page, phase) {
  const cdp = await page.context().newCDPSession(page);
  let id = 0;
  const workers = new Set();
  const pending = new Map();
  cdp.on("Target.attachedToTarget", ({ sessionId, targetInfo }) => {
    if (targetInfo.type === "worker") workers.add(sessionId);
  });
  cdp.on("Target.receivedMessageFromTarget", ({ message }) => {
    const { id, result, error } = JSON.parse(message);
    pending.get(id)?.(result ?? error);
  });
  function send(sessionId, method, params) {
    const key = ++id;
    const result = new Promise(resolve => pending.set(key, resolve));
    return cdp.send("Target.sendMessageToTarget", {
      sessionId, message: JSON.stringify({ id: key, method, params })
    }).then(() => result);
  }
  try {
    await cdp.send("Target.setAutoAttach", { autoAttach: true, waitForDebuggerOnStart: false, flatten: false });
    assert.equal(workers.size, 4);
    const values = await Promise.all([...workers].map(async session => {
      const { result } = await send(session, "Runtime.evaluate", { expression: "WebAssembly.Memory.prototype" });
      const { objects } = await send(session, "Runtime.queryObjects", { prototypeObjectId: result.objectId });
      const answer = await send(session, "Runtime.callFunctionOn", {
        objectId: objects.objectId, returnByValue: true,
        functionDeclaration: "function() { return [self.name, this.map(m => m.buffer.byteLength)] }"
      });
      return answer.result.value;
    }));
    assert.deepEqual(values.map(([role]) => role).sort(), ["build", "execution", "shell", "state"]);
    const peaks = memory[phase] ??= {};
    for (const [role, sizes] of values) {
      assert.equal(sizes.length, 1, role);
      assert(sizes[0] > 0 && sizes[0] <= 128 * 1024 * 1024, role);
      peaks[role] = Math.max(peaks[role] ?? 0, sizes[0]);
    }
  } finally {
    await cdp.detach();
  }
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
  // The card's own check (D-379) ends first: it holds the one operation the build and the run below need.
  await page.getByRole("status").filter({ hasText: "Check finished" }).waitFor();
  const mug = page.locator('[data-target="cart.add:mug"]');
  await mug.click();
  const quantity = n => page.waitForFunction(n => document.body.innerText.includes("Mug × " + n), n);
  await quantity(1);
  await memorySample(page, "cart");
  assert.equal(await page.evaluate(() => window.velme.shell.layout.submit(55)), "committed");
  await memorySample(page, "layout");
  assert.equal(await page.evaluate(() => window.velme.shell.panel.submit("Preview", "0")), "committed");
  await memorySample(page, "panel");
  assert.equal(await page.evaluate(() => window.velme.shell.selection.submit("s18446744073709551615")), "committed");
  await memorySample(page, "selection");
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
    await memorySample(page, role);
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
  await click(page, "Gallery");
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
  let starts = 0, pending;
  async function discard() {
    if (!pending) return;
    const request = pending;
    pending = undefined;
    const reply = await page.evaluate(() => trace.consume());
    const { demo, kind, ...ids } = JSON.parse(sections(request)[0]);
    assert.equal(sections(new Uint8Array(reply))[0], JSON.stringify({ ...ids, record: demo, status: "ok" }),
      "suppressed shadow reply");
  }
  const goal = {
    program, identity, calls: 0,
    completed(name, schedule) { cases.push({ name, schedule, ...program }); },
    async start(instance) {
      await page.evaluate(({ url, instance }) => {
        if (trace.shadow) throw Error("missing termination");
        trace.deadline = performance.now() + 30000;
        trace.shadow = new Worker(url, { type: "module", name: "shell" });
        trace.message = { ...trace.init, instance };
      }, { url: site.origin + site.shellWorker, instance });
      const hello = await page.evaluate(() => window.shadowRequest(trace.shadow, trace.message, 30000));
      assert.deepEqual(hello, { ...identity, instance });
      starts++;
      return hello;
    },
    async stop() {
      try {
        await discard();
      } finally {
        await page.evaluate(() => {
          trace.shadow.terminate();
          trace.shadow = null;
        });
      }
    },
    async post(bytes, warmup = false) {
      await discard();
      await page.evaluate(({ bytes, warmup }) => {
        const message = { op: "step", frame: new Uint8Array(bytes) };
        const budget = warmup ? trace.deadline - performance.now() : 100;
        if (budget <= 0) throw Error("shadow startup timeout");
        trace.pending = window.shadowRequest(trace.shadow, message, budget)
          .then(reply => ({ reply }), error => ({ error: error.message }));
      }, { bytes: [...bytes], warmup });
      pending = bytes;
    },
    async step(_, warmup) {
      pending = undefined;
      const reply = await page.evaluate(() => trace.consume());
      assert(reply, "missing shadow reply");
      if (!warmup) this.calls++;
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
  // Only the suppressed reply is wrong. Exercise both ways a pending response can be discarded.
  const ids = { release: program.release, instance: "1", epoch: "0", revision: "0", event: "1", generation: "0" };
  const probe = frame([JSON.stringify({ ...ids, demo: "settings", kind: theme.kind }), "{}", "{}"]);
  for (const patch of [{ status: "refused" }, { event: "2" }]) {
    const reply = frame([JSON.stringify({ ...ids, record: "settings", status: "ok", ...patch }), "{}", "[]"]);
    await page.evaluate(bytes => {
      trace.shadow = {
        postMessage() { this.onmessage({ data: { op: "step", reply: new Uint8Array(bytes) } }); },
        terminate() {}
      };
    }, [...reply]);
    await goal.post(probe);
    if (patch.status) await assert.rejects(goal.stop(), /suppressed shadow reply/);
    else {
      await assert.rejects(goal.post(probe), /suppressed shadow reply/);
      await goal.stop();
    }
  }
  const before = await workerCounts(page);
  const entries = JSON.parse(await readFile(process.env.VELME_SETTINGS_DOSSIER, "utf8"));
  const domain = [];
  goal.completed("settings", await settingsDomain(goal, domain));
  const parity = await settingsParity(goal, entries.slice(0, 1048), domain);
  const layout = await layoutParity(goal, entries.slice(1048, 1351));
  const panel = await panelParity(goal, entries.slice(1351, 1387));
  const selection = await selectionParity(goal, entries.slice(1387));
  await shadow(goal);
  await mutants(goal);
  assert(starts > cases.length);
  assert.deepEqual(await workerCounts(page), before.map(n => n + starts));
  await page.close();
  if (process.env.VELME_SHADOW_EVIDENCE) {
    await writeFile(process.env.VELME_SHADOW_EVIDENCE, JSON.stringify([...cases, parity, layout, panel, selection]), { flag: "wx" });
  }
}

try {
  await checkFallbackCounter();
  await repeatedNotices();
  await ac_web_12_layout();
  for (const width of [1440, 390]) await ac_web_13_panel(width);
  await ac_web_11();
  await lockedShadow();
  await elapsedDeadline();
  await protocol();
  await closure();
  await deadlines(false, true);
  await deadlines(true, false);
  await lanes();
  assert.deepEqual(Object.keys(memory), ["cart", "layout", "panel", "selection", "build", "execution"]);
  console.log("Worker linear bytes by phase (information only)", memory);
  if (process.env.VELME_SHELL_MEMORY) await writeFile(process.env.VELME_SHELL_MEMORY, JSON.stringify(memory), { flag: "wx" });
  assert.deepEqual(outside, []);
} finally {
  await browser.close();
  site.server.close();
  clearTimeout(watchdog);
}
