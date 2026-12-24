import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { deflateRawSync, inflateRawSync } from "node:zlib";
import { basename, dirname, join } from "node:path";
import { chromium } from "playwright-core";
import { serve } from "./pages.mjs";

const deadline = setTimeout(() => { console.error("shell deadline"); process.exit(1); }, 120000);
const site = await serve(process.argv[2]);
const browser = await chromium.launch();
const errors = [];
const digest = bytes => createHash("sha256").update(bytes).digest("hex");
const source = "examples/beginner/double_then_add_one.velme";
const captures = process.env.VELME_CAPTURE;
const capture = async (page, name) => {
  if (captures) await page.screenshot({ path: join(captures, name + ".png") });
};

function observe() {
  window.events = [];
  window.violations = [];
  addEventListener("securitypolicyviolation", e => window.violations.push([e.violatedDirective,e.sourceFile,e.lineNumber,e.columnNumber,e.target.outerHTML?.slice(0,180)]));
  const Worker = window.Worker;
  window.retired = new WeakSet();
  // Count finished SHA-256 digests; the counter moves before the caller's continuation runs.
  const digest = SubtleCrypto.prototype.digest;
  SubtleCrypto.prototype.digest = function (...args) {
    return digest.apply(this, args).then(value => { window.digests = (window.digests ?? 0) + 1; return value; });
  };
  window.Worker = class extends Worker {
    constructor(url, options) {
      super(url, options);
      this.shell = options?.name === "shell";
    }
    terminate() {
      super.terminate();
      window.retired.add(this);
    }
    postMessage(data, transfers) {
      // A preference, split or tab step is not project work (D-363, D-366).
      if (this.shell && data.op === "step") return super.postMessage(data, transfers);
      if (data.op === "init" && window.holdInit) {
        const deliver = this.onmessage;
        this.onmessage = event => { window.releaseInit = () => deliver.call(this, event); };
      }
      if (data.op === "init" && data.role === "build") {
        if (window.started) this.addEventListener("message", () => { window.restarted = true; }, { once: true });
        window.started = true;
      }
      if (data.op === "inspect") {
        this.addEventListener("message", ({ data: reply }) => {
          const { workerId, id, revision, fileGeneration, ticket } = reply;
          window.admission = { worker: this, accept: { op: "accept", workerId, id, revision, fileGeneration, ticket } };
        }, { once: true });
      }
      if (data.op !== "init") window.events.push({ op: data.op, at: performance.now() });
      if (data.op === "paste_submit" && window.holdPaste) {
        window.releasePaste = () => super.postMessage(data, transfers);
        return;
      }
      if (data.op === "inspect" && window.holdPreview) {
        const deliver = this.onmessage;
        this.onmessage = event => { window.previewHeld = true; window.releasePreview = () => deliver(event); };
      }
      if (data.op === "check" && window.hold) {
        const deliver = this.onmessage;
        window.checkWorker = this;
        this.onmessage = event => { window.releaseCheck = () => deliver(event); };
      }
      super.postMessage(data, transfers);
    }
  };
}

async function visit(suffix = "", clock = false) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(5000);
  page.on("pageerror", e => errors.push(String(e)));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  await page.addInitScript(observe);
  await page.addInitScript({ path: "tests/browser/node_modules/axe-core/axe.min.js" });
  if (clock) await page.clock.install();
  await page.goto(site.origin + "/" + suffix);
  await page.waitForFunction(() => window.velme?.manifest);
  return page;
}

async function clean(page) {
  assert.deepEqual(await page.evaluate(() => window.violations), [], "CSP violation");
  assert.deepEqual(errors, [], "browser errors");
}

async function axe(page, label) {
  const violations = await page.evaluate(async () => {
    const report = await window.axe.run(document, { runOnly: { type: "tag",
      values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] } });
    return report.violations.map(v => [v.id, v.nodes.map(n => [n.target, n.failureSummary])]);
  });
  assert.deepEqual(violations, [], label);
  await clean(page);
}

const button = (page, name) => page.getByRole("button", { name, exact: true });
const tab = (page, name) => page.getByRole("tab", { name, exact: true }).click();
const card = page => page.locator(".card", { hasText: "double_then_add_one.velme" });
const editor = page => page.locator(".cm-content");
const ops = page => page.evaluate(() => window.events.map(e => e.op));
// Pause the page clock, so the 700 ms debounce and every other page timer fire only on `runFor`: with a running fake
// clock a slow runner's own delays fired the debounced Check at a point the test did not choose.
const pause = page => page.clock.pauseAt(Date.now() + 1000);

async function refused(mutate, reason) {
  const manifest = structuredClone(site.manifest);
  mutate(manifest);
  const json = JSON.stringify(manifest);
  repin(json);
  const page = await visit();
  try {
    if (reason === "manifest") {
      await page.getByText("Invalid gallery manifest.").waitFor();
      assert.equal(await card(page).count(), 0);
    } else {
      await card(page).click();
      await page.getByText(/Cannot open this project/).waitFor();
    }
    assert.equal(await page.evaluate(() => window.velme.committed.frame), undefined);
    assert.deepEqual((await ops(page)).filter(op => op !== "inspect"), []);
    await clean(page);
  } finally {
    site.state.replace.clear();
    await page.close();
  }
}

function repin(json) {
  const html = site.files.get("/index.html").toString();
  site.state.replace.set("/manifest.json", json);
  site.state.replace.set("/index.html", html.replace(digest(site.files.get("/manifest.json")), digest(json)));
}

const base = site.manifest.gallery[0];
const assetText = field => site.files.get("/assets/gallery-" + base.sha256[base[field]] + ".txt").toString();
const example = assetText("source");
const lock = assetText("lock");
const emptyGoal = 'language: velme/0.3\n\ngoal Main() -> Number:\n    plan: "One."\n    check:\n        - result == 1\n';

function sharedHash(code, raw) {
  const json = JSON.stringify({ release: site.manifest.release_id, id: source, source: code, lock: raw });
  return "#project=" + deflateRawSync(json).toString("base64url");
}

async function workspace(hash = "#gallery=" + encodeURIComponent(source)) {
  const page = await visit(hash);
  await editor(page).waitFor();
  await button(page, "Got it").click();
  assert.deepEqual(await ops(page), ["inspect"]);
  await page.evaluate(() => { window.events = []; });
  return page;
}

async function done(page) {
  await clean(page);
  await page.close();
}

async function replaceSource(page, code) {
  await editor(page).click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(code);
}

// p7p1b_r1_1: a failing shell must still be able to veto publication.
function p7p1b_r1_1() {
  assert.equal(basename(dirname(process.argv[2])), "generation", "shell ran outside private generation");
}

async function p7p1b_r2_2() {
  const page = await workspace();
  const before = page.url();
  let intercept;
  const pending = new Promise(resolve => { intercept = resolve; });
  await page.route("**/assets/gallery-*", intercept, { times: 1 });
  await page.evaluate(() => { location.hash = "#gallery=" + window.velme.manifest.gallery[0].source; });
  const route = await pending;
  await replaceSource(page, "# do not discard");
  await route.continue();
  await button(page, "Stay").click();
  assert.equal(await editor(page).innerText(), "# do not discard");
  assert.equal(page.url(), before);
  await capture(page, "25-guard");
  await done(page);
}

async function p7p1b_r1_3() {
  const missing = lock.replace(/(name\s+= "Double"[^]*?artifact\s+= "b3:)\w+/, "$1" + "0".repeat(64));
  assert.notEqual(missing, lock);
  const page = await workspace(sharedHash(example, missing));
  await button(page, "Check").click();
  await page.locator("#panel").getByText(/VL0701/).first().waitFor();
  assert.equal(await page.getByText("No problems").count(), 0);
  await capture(page, "26-check-error");
  await tab(page, "Preview");
  await button(page, "Preview requests").click();
  await page.locator("#panel").getByText(/VL07/).first().waitFor();
  await capture(page, "27-preview-error");
  await done(page);
}

async function p7p1b_r1_4() {
  const page = await workspace();
  await button(page, "Run").click();
  await page.locator("#output").waitFor();
  await replaceFrame(page);
  await page.locator("#output").waitFor({ state: "detached" });
  await tab(page, "Trace");
  assert.equal(await page.locator("summary").count(), 0);
  await done(page);
}

async function p7p1b_r1_5() {
  await refused(m => {
    const files = m.gallery[0].sha256;
    delete files[Object.keys(files).find(key => key.endsWith(".json"))];
  }, "asset");
  await refused(m => {
    const card = m.gallery[0];
    const deep = path => path.replace("examples/", "examples/" + "d/".repeat(31));
    card.source = deep(card.source);
    card.lock = deep(card.lock);
    card.sha256 = Object.fromEntries(Object.entries(card.sha256).map(([k, v]) => [deep(k), v]));
  }, "manifest");
}

async function p7p1b_r1_6() {
  const code = "# misleading \u202e text \u2069\n" + example;
  const page = await workspace(sharedHash(code, lock));
  const visible = await editor(page).innerText();
  assert(visible.includes("\\u202e") && visible.includes("\\u2069") && !/[\u202e\u2069]/.test(visible));
  await capture(page, "28-escaped");
  await button(page, "Share").click();
  const hash = new URL(await page.getByLabel("Project link").inputValue()).hash;
  assert.equal(JSON.parse(inflateRawSync(Buffer.from(hash.slice(9), "base64url"))).source, code);
  await done(page);
}

async function p7p1b_r1_7() {
  const page = await workspace(sharedHash(example, lock + "\n"));
  await button(page, "Run").click();
  await page.locator("#output").waitFor();
  await tab(page, "Lock");
  assert.equal(await page.locator("summary").filter({ hasText: "· locked" }).count(), 3);
  await page.getByText("Double · locked").click();
  assert.match(await page.locator("details[open]").innerText(), /Built version b3:[a-f0-9]{64}\nNot tested in this browser\./);
  await capture(page, "29-verified");
  await done(page);
}

async function p7p1b_r1_8() {
  const page = await visit();
  await button(page, "Start empty").click();
  await replaceSource(page, emptyGoal);
  await button(page, "Run").click();
  await page.getByText("Needs build", { exact: true }).waitFor();
  assert.match(await page.locator("#panel").innerText(), /Main/);
  await capture(page, "30-empty-goal");
  await done(page);
}

async function ac_web_02_input() {
  const page = await workspace();
  await tab(page, "Run");
  const input = page.getByLabel("Input (JSON)");
  assert.deepEqual(JSON.parse(await input.inputValue()), { x: 4 });
  await input.fill('{"x": 5}');
  await input.press("Control+Enter");
  assert.equal(await page.locator("#output").innerText(), "Main(5) = 11");
  await capture(page, "input-success");
  await button(page, "Share").click();
  const link = new URL(await page.getByLabel("Project link").inputValue());
  assert.match(link.hash, /^#project=/);
  await button(page, "Close").click();
  await input.fill('{"x": "a"}');
  assert.equal(await page.locator("#output").count(), 0);
  await button(page, "Run").click();
  await page.getByText("Run refused").waitFor();
  // Finding 7: check the input diagnostic independently of the location.
  const refusal = await page.locator("#panel .row").first().innerText();
  assert.match(refusal, /VL0902/);
  assert(refusal.includes("Input `x` should be Number, but got text."));
  assert.equal(await page.locator("#output").count(), 0);
  await capture(page, "input-refused");
  // Finding 2: admission must not decode the draft input.
  await button(page, "Share").click();
  const download = page.waitForEvent("download");
  await button(page, "Download project (.zip)").click();
  // Round 2 findings 1 and 7: the gallery pin no longer fits the downloaded signature.
  const manifest = structuredClone(site.manifest);
  manifest.gallery[0].input = { y: 5 };
  repin(JSON.stringify(manifest));
  // AC-WEB-02 round 3 finding 7: a slow archive cannot replace a later selection.
  const race = await visit();
  await race.evaluate(() => {
    const read = File.prototype.arrayBuffer;
    File.prototype.arrayBuffer = function () {
      File.prototype.arrayBuffer = read;
      return new Promise(resolve => { window.finishRead = async () => resolve(await read.call(this)); });
    };
  });
  const path = await (await download).path();
  await race.locator("input[type=file]").setInputFiles(path);
  await race.waitForFunction(() => window.finishRead);
  await button(race, "Start empty").click();
  await editor(race).waitFor();
  await button(race, "Got it").click();
  await button(race, "Share").click();
  await race.evaluate(() => window.finishRead());
  assert(await race.locator("dialog").isVisible());
  await capture(race, "input-late");
  // AC-WEB-02 round 3 finding 1: an untitled import still needs locked admission.
  const { stored } = await import("../../playground/project.ts");
  const bad = { release: site.manifest.release_id, id: "untitled.velme", source: example, lock: "[" };
  await race.locator("dialog input[type=file]").setInputFiles({ name: "bad.zip", mimeType: "application/zip",
    buffer: Buffer.from(stored([["project.json", Buffer.from(JSON.stringify(bad))]])) });
  await race.getByText(/Cannot open this project/).waitFor();
  await capture(race, "input-lock");
  await done(race);

  const imported = await visit();
  await button(imported, "Start empty").click();
  await editor(imported).waitFor();
  await button(imported, "Got it").click();
  await button(imported, "Share").click();
  await imported.locator("dialog input[type=file]").setInputFiles(path);
  await imported.locator(".cm-line").filter({ hasText: "goal Double" }).first().waitFor();
  site.state.replace.clear();
  await button(imported, "Run").click();
  await imported.getByText("Run refused").waitFor();
  assert.equal(await imported.getByLabel("Input (JSON)").inputValue(), '{"x": "a"}');
  assert.equal(await imported.locator("#panel .row").first().innerText(), refusal);
  assert.equal(await imported.locator("#output").count(), 0);
  await done(imported);
  await button(page, "Close").click();
  await button(page, "Reset").click();
  await button(page, "Reset project to the gallery original").click();
  await tab(page, "Run");
  assert.deepEqual(JSON.parse(await input.inputValue()), { x: 4 });
  // Finding 6: editing input expires reset undo.
  await input.fill('{"x": 6}');
  assert.equal(await button(page, "Undo reset").count(), 0);
  // Round 2 finding 4: escaped link payload overflows while the stored input fits.
  await input.evaluate(node => {
    node.value = '"'.repeat(2100000);
    node.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await button(page, "Share").click();
  await page.getByText("Project link exceeds 4 MiB.").waitFor();
  await button(page, "Download project (.zip)").waitFor();
  await capture(page, "input-zip-only");
  await done(page);
  // Finding 1: edit just the input while a replacement is being admitted.
  const pending = await workspace();
  await tab(pending, "Run");
  await pending.evaluate(h => { window.holdPreview = true; location.hash = h; }, link.hash);
  await pending.waitForFunction(() => window.previewHeld);
  await pending.getByLabel("Input (JSON)").fill('{"x": 7}');
  await pending.evaluate(() => window.releasePreview());
  await button(pending, "Stay").click();
  assert.equal(await pending.getByLabel("Input (JSON)").inputValue(), '{"x": 7}');
  await done(pending);
  const copy = await workspace(link.hash);
  await tab(copy, "Run");
  assert.equal(await copy.getByLabel("Input (JSON)").inputValue(), '{"x": 5}');
  await copy.setViewportSize({ width: 390, height: 844 });
  await capture(copy, "input-phone");
  await done(copy);
}

async function p7p1b_r1_9() {
  const manifest = structuredClone(site.manifest);
  manifest.gallery[0].input.x = "precise";
  repin(JSON.stringify(manifest).replace('"precise"', "9007199254740993"));
  try {
    const page = await workspace();
    await button(page, "Run").click();
    assert.equal(await page.locator("#output").innerText(), "Main(9007199254740993) = 18014398509481987");
    await done(page);
  } finally { site.state.replace.clear(); }
}

async function p7p1b_r1_10() {
  const page = await workspace();
  await pause(page);
  await tab(page, "Preview");
  await replaceSource(page, example + "\n# preview");
  await button(page, "Preview requests").click();
  await page.getByText(/prepared_count/).waitFor();
  await page.clock.runFor(710);
  await tab(page, "Check");
  await page.getByText("No problems").waitFor();
  assert.equal((await ops(page)).at(-1), "check");
  await done(page);
}

async function currentVerdict(page) {
  const revision = await page.locator("footer").getByText(/^Revision /).innerText();
  await page.getByText("Checked " + revision.toLowerCase() + " at").waitFor();
  await page.getByRole("status").filter({ hasText: /^Check finished$/ }).waitFor();
}

async function p7p1b_r1_11() {
  for (const manual of [true, false]) {
    const page = await workspace();
    await page.evaluate(() => { window.hold = true; });
    if (manual) await button(page, "Check").click();
    else await replaceSource(page, "bad");
    await page.waitForFunction(() => window.releaseCheck);
    await replaceSource(page, example + "\n# new");
    assert.equal(await button(page, "Cancel").count(), 1);
    await page.locator("footer").filter({ hasText: /[1-9] s/ }).waitFor();
    assert.match(await page.locator("footer").innerText(), /[1-9] s/);
    assert.deepEqual(await ops(page), ["check"]);
    await page.evaluate(() => { window.hold = false; window.releaseCheck(); });
    await page.getByText("No problems").waitFor();
    await currentVerdict(page);
    assert.deepEqual(await ops(page), ["check", "check"]);
    await done(page);
  }
}

async function p7p1b_r1_12() {
  const size = 4194304 - Buffer.byteLength(JSON.stringify({ release: site.manifest.release_id,
    id: source, source: example, lock }));
  const page = await workspace(sharedHash(example, lock + " ".repeat(size - 2)));
  await replaceSource(page, example + "\n# over the limit");
  await button(page, "Share").click();
  await page.getByText(/4 MiB/).waitFor();
  assert.equal(await page.getByLabel("Project link").count(), 0);
  assert.equal(await button(page, "Download project (.zip)").count(), 0);
  await capture(page, "31-size");
  await done(page);
}

async function p7p1b_r1_13() {
  const page = await workspace();
  const divider = page.getByLabel("Editor width");
  const { x, y, width } = await divider.boundingBox();
  await page.mouse.move(x + width / 2, y + 50);
  await page.mouse.down();
  await page.mouse.move(650, y + 50, { steps: 10 });
  await page.mouse.up();
  assert(Math.abs((await divider.boundingBox()).x - 650) < 10, "divider drag");
  await capture(page, "32-split");
  await done(page);
}

async function p7p1b_r1_14() {
  const page = await workspace();
  await replaceSource(page, emptyGoal.replace('"One."', '"🙃" @'));
  await button(page, "Check").click();
  assert.equal(await page.locator(".problem").first().innerText(), "@");
  await page.keyboard.press("F8");
  assert.equal(await caret(page), '    plan: "🙃" '.length);
  await done(page);
}

function caret(page) {
  return editor(page).evaluate(el => {
    const selection = el.getRootNode().getSelection();
    const range = document.createRange();
    range.selectNodeContents(selection.focusNode.parentElement.closest(".cm-line"));
    range.setEnd(selection.focusNode, selection.focusOffset);
    return range.toString().length;
  });
}

async function p7p1b_r1_15() {
  const page = await workspace();
  await page.evaluate(() => {
    const schedule = window.setTimeout;
    window.setTimeout = (fn, delay, ...args) => schedule(fn, delay === 700 ? 30000 : delay, ...args);
  });
  await replaceSource(page, "bad\nbad\nbad");
  await page.keyboard.press("Control+Shift+Enter");
  await page.waitForFunction(() => window.events.length, null, { polling: 25 });
  assert.deepEqual(await ops(page), ["check"]);
  await page.locator(".row").nth(1).waitFor();
  for (const [key, index] of [["F8", 0], ["F8", 1], ["Shift+F8", 0]]) {
    await page.keyboard.press(key);
    assert.equal(await caret(page), 0);
    assert(await page.locator(".cm-line").nth(index).evaluate(line =>
      line.contains(line.getRootNode().getSelection().focusNode)));
  }
  await done(page);
}

async function p7p1b_r1_16() {
  const page = await workspace();
  await button(page, "Run").click();
  assert.equal(await page.locator("#output").innerText(), "Main(4) = 9");
  for (const panel of ["Run", "Check"]) {
    await tab(page, panel);
    assert.match(await page.locator("#panel .trusted").innerText(), /revision 1 at \d+:\d+.* · \d+ ms/i);
  }
  await done(page);
}

async function controls() {
  const page = await visit();
  await button(page, "Start empty").click();
  await editor(page).waitFor();
  await capture(page, "20-empty");
  await button(page, "Got it").click();
  await button(page, "Gallery").click();
  await card(page).click();
  await editor(page).waitFor();
  assert.equal(await button(page, "Got it").count(), 0);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Tab");
  assert(!await editor(page).evaluate(node => node.matches(":focus")), "editor keyboard trap");
  await page.getByLabel("Editor width").focus();
  await page.keyboard.press("ArrowRight");
  assert.equal(await page.getByLabel("Editor width").inputValue(), "56");
  await button(page, "Settings").click();
  await page.getByLabel("Theme").selectOption("dark");
  await page.getByLabel("Font size").selectOption({ label: "20" });
  await button(page, "Close").click();
  await capture(page, "21-dark");
  await axe(page, "Dark");
  await clean(page);
  // The explicit Check follows the edit directly, inside the 700 ms debounce even on a slow runner.
  await editor(page).click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("bad");
  await page.keyboard.press("Control+Shift+Enter");
  await page.getByText(/VL0101/).waitFor();
  await page.locator(".problem").first().waitFor();
  await capture(page, "22-problem");
  await page.keyboard.press("F8");
  await page.keyboard.press("Shift+F8");
  assert(await editor(page).evaluate(node => node.matches(":focus")));
  await button(page, "Reset").click();
  await button(page, "Reset project to the gallery original").click();
  await capture(page, "23-undo");
  await page.evaluate(() => { window.hold = true; });
  await page.waitForFunction(() => window.releaseCheck);
  // p7p1b_r4_1: a held automatic Check must be retired without delivering its reply.
  await page.evaluate(() => { window.auto = window.checkWorker; window.releaseCheck = null; });
  await button(page, "Run").click();
  assert(await page.evaluate(() => window.retired.has(window.auto)), "Run left automatic Check active");
  await page.waitForFunction(() => window.releaseCheck);
  assert.equal((await ops(page)).filter(op => op === "check").length, 4);
  await page.locator("#panel").focus();
  await page.keyboard.press("Escape");
  await page.getByText(/stopped by the user/).waitFor();
  await capture(page, "24-cancelled");
  await page.clock.install();
  await page.evaluate(() => { window.releaseCheck = null; });
  await button(page, "Check").click();
  await page.waitForFunction(() => window.releaseCheck);
  await page.clock.runFor(21000);
  await page.getByText(/s remaining/).waitFor();
  await capture(page, "18-countdown");
  await page.clock.runFor(10000);
  await page.getByText(/stopped at the limit/).waitFor();
  await capture(page, "25-limit");
  await clean(page);
  await page.close();
}

async function replaceFrame(page) {
  await page.evaluate(() => {
    const frame = window.velme.committed.frame;
    const view = new DataView(frame.buffer);
    let at = 0;
    for (let i = 0; i < 4; i++) at += 4 + view.getUint32(at, true);
    frame.set(new TextEncoder().encode('{"x":5}'), at + 4);
    window.velme.load(frame);
  });
}

async function p7p1b_r2_3() {
  const page = await workspace(sharedHash("# \u202e\n" + example, lock));
  await button(page, "Run").click();
  await page.locator("#output").waitFor();
  assert.equal(await page.locator("#output").innerText(), "Main(4) = 9");
  await page.getByText(/VL0107/).first().waitFor();
  await capture(page, "warnings");
  await done(page);
}

async function p7p1b_r2_4() {
  const page = await workspace();
  await pause(page);
  await replaceSource(page, example + "\n# pending");
  await replaceFrame(page);
  await page.clock.runFor(1000);
  assert(!((await ops(page)).includes("check")), "external replacement checked stale edit");
  await done(page);
}

async function p7p1b_r2_5(kind) {
  const m = structuredClone(site.manifest);
  const c = m.gallery[0];
  const double = lock.match(/name\s+= "Double"[^]*?artifact\s+= "b3:(\w+)"/)[1];
  const artifact = Object.keys(c.sha256).find(k => k.includes(double));
  assert(artifact);
  function pin(path, text) {
    const hash = digest(text);
    const key = "assets/gallery-" + hash + ".txt";
    site.files.set("/" + key, Buffer.from(text));
    c.sha256[path] = m.sha256[key] = hash;
  }
  if (kind === "missing") {
    pin(c.lock, lock.replace(/file\s+= "double_then_add_one.velme"(?=\nname\s+= "Double")/, "file='double_then_add_one.velme'"));
    delete c.sha256[artifact];
  } else if (kind === "corrupt") pin(artifact, "{}");
  else if (kind === "compact") pin(c.lock, lock.replaceAll("= ", "="));
  else if (kind !== "duplicate") {
    c.source = source.replace(basename(source), kind);
    c.sha256[c.source] = c.sha256[source];
    delete c.sha256[source];
    pin(c.lock, lock.replaceAll(basename(source), kind));
  }
  let json = JSON.stringify(m);
  if (kind === "duplicate") json = json.replace('"x":4', '"x":9007199254740993,"x":4');
  repin(json);
  const page = await visit();
  try {
    await page.locator(".card").first().click();
    await page.locator(".cm-content").or(page.getByText(/Cannot open this project/)).first().waitFor();
    const valid = ["compact", "math.v2.velme"].includes(kind);
    assert.equal(await page.evaluate(() => !!window.velme.committed.frame), valid, kind);
    // A project the card opens gets its one Check (D-379); a refused one gets none.
    if (valid) await page.getByRole("status").filter({ hasText: /^Check finished$/ }).waitFor();
    assert.deepEqual(await ops(page), valid ? ["inspect", "check"] : ["inspect"]);
    if (valid) {
      await button(page, "Got it").click();
      await button(page, "Run").click();
      await page.getByText("Main(4) = 9").waitFor();
    }
  } finally {
    site.state.replace.clear();
    await done(page);
  }
}

async function p7p1b_r2_10(active) {
  const page = await workspace();
  await pause(page);
  await page.evaluate(() => { window.hold = true; window.holdPreview = true; });
  await tab(page, "Preview");
  await replaceSource(page, example + "\n# newest");
  if (active) {
    await page.clock.runFor(710);
    await page.waitForFunction(() => window.releaseCheck);
    await tab(page, "Preview");
  }
  await button(page, "Preview requests").click();
  if (active) await page.evaluate(() => { window.hold = false; window.releaseCheck(); });
  await page.waitForFunction(() => window.previewHeld);
  await page.clock.runFor(710);
  await page.evaluate(() => { window.hold = false; });
  await button(page, "Cancel").click();
  await tab(page, "Check");
  await page.getByText("No problems").waitFor();
  assert.deepEqual(await ops(page), active ? ["check", "inspect"] : ["inspect", "check"]);
  await done(page);
}

async function p7p1b_r2_14(cluster) {
  const page = await workspace();
  await replaceSource(page, emptyGoal.replace('"One."', '"One."' + cluster));
  await page.getByText(/VL0101/).first().waitFor();
  const mark = page.locator(".cm-line .problem").first();
  assert.equal(await mark.textContent(), cluster);
  assert((await mark.boundingBox()).width > 0);
  await capture(page, cluster.length === 2 && cluster.startsWith(" ") ? "combining" : "emoji");
  await done(page);
}

async function p7p1b_r3_1() {
  const bad = lock.replace(/(name\s+= "Double"[^]*?artifact\s+= "b3:)\w+/, "$1" + "0".repeat(64));
  const hash = sharedHash(example, bad);
  const page = await workspace(hash);
  assert.equal(await page.evaluate(() => window.velme.committed.frame), undefined);
  await button(page, "Check").click();
  await page.getByText(/VL0701/).first().waitFor();
  assert.equal(await page.evaluate(() => window.velme.committed.frame), undefined);
  await done(page);

  const retained = await workspace();
  const before = await retained.evaluate(() => Array.from(window.velme.committed.frame));
  await retained.evaluate(h => { location.hash = h; }, hash);
  await retained.getByText(/Cannot open this project/).waitFor();
  assert.deepEqual(await retained.evaluate(() => Array.from(window.velme.committed.frame)), before);
  await done(retained);
}

async function p7p1b_r3_2(dir) {
  await refused(m => {
    const card = m.gallery[0];
    const move = path => path.replace("/beginner/", "/" + dir + "/");
    card.source = move(card.source);
    card.lock = move(card.lock);
    card.sha256 = Object.fromEntries(Object.entries(card.sha256).map(([k, v]) => [move(k), v]));
  }, "asset");
}

async function p7p1b_r3_3() {
  const page = await workspace();
  await pause(page);
  await page.evaluate(() => { window.hold = true; });
  await replaceSource(page, example + "\n# prior");
  await page.clock.runFor(710);
  await page.waitForFunction(() => window.releaseCheck);
  await replaceSource(page, example + "\n# latest");
  await page.clock.runFor(710);
  await tab(page, "Preview");
  await button(page, "Preview requests").click();
  await page.evaluate(() => { window.hold = false; window.releaseCheck(); });
  await page.waitForFunction(() => window.events.length >= 2);
  assert.deepEqual((await ops(page)).slice(0, 2), ["check", "inspect"]);
  await page.getByText(/prepared_count/).waitFor();
  await tab(page, "Check");
  await currentVerdict(page);
  assert.deepEqual(await ops(page), ["check", "inspect", "accept", "check"]);
  await done(page);
}

async function p7p1b_r3_4() {
  const m = structuredClone(site.manifest);
  const broken = structuredClone(m.gallery[0]);
  const move = path => path.replace("/beginner/", "/broken/");
  broken.source = move(broken.source);
  broken.lock = move(broken.lock);
  broken.sha256 = Object.fromEntries(Object.entries(broken.sha256).map(([k, v]) => [move(k), v]));
  broken.input = { x: "invalid" };
  m.gallery.push(broken);
  repin(JSON.stringify(m));
  try {
    const page = await workspace();
    await page.clock.install({ time: new Date("2026-01-01") });
    await page.clock.pauseAt(new Date("2026-01-01T00:00:01Z"));
    await replaceSource(page, example + "\n# keep");
    await page.evaluate(id => { location.hash = "#gallery=" + id; }, broken.source);
    await button(page, "Discard changes").click();
    await page.getByText(/Cannot open this project/).waitFor();
    await page.clock.runFor(1400);
    await currentVerdict(page);
    assert.deepEqual(await ops(page), ["inspect", "check"]);
    await done(page);
  } finally { site.state.replace.clear(); }
}

async function p7p1b_r3_5() {
  const page = await workspace();
  await button(page, "Gallery").click();
  await button(page, "Start empty").click();
  await editor(page).waitFor();
  assert.equal(await page.evaluate(() => {
    const { worker, accept } = window.admission;
    if (!accept.ticket) throw Error("missing admission ticket");
    worker.postMessage(accept);
    return window.retired.has(worker);
  }), true, "admission worker still executable");
  await done(page);
}

async function p7p1b_r3_6() {
  const page = await workspace();
  await page.evaluate(h => { window.holdPreview = true; location.hash = h; }, sharedHash("# old\n" + example, lock));
  await page.waitForFunction(() => window.previewHeld);
  await page.evaluate(h => { window.holdPreview = false; location.hash = h; }, sharedHash("# new\n" + example, lock));
  await page.locator(".cm-line").filter({ hasText: "# new" }).waitFor();
  assert.deepEqual(await ops(page), ["inspect", "inspect"]);
  await done(page);
}

async function p7p1b_r3_7() {
  const page = await workspace();
  await pause(page);
  await page.evaluate(() => { window.hold = true; });
  await replaceSource(page, example + "\n# held");
  await page.clock.runFor(710);
  await page.waitForFunction(() => window.releaseCheck);
  await replaceFrame(page);
  await page.waitForFunction(() => window.restarted);
  await page.evaluate(() => window.releaseCheck());
  await page.getByRole("status").filter({ hasText: /^Ready$/ }).waitFor();
  assert.equal(await button(page, "Cancel").count(), 0);
  await done(page);
}

async function p7p1b_r3_8() {
  const page = await workspace(sharedHash("# \u202e\n" + example, lock));
  await tab(page, "Preview");
  await button(page, "Preview requests").click();
  await page.getByText(/VL0107/).waitFor();
  assert.equal(await page.getByText("Preview refused").count(), 0);
  await page.getByText(/prepared_count/).waitFor();
  await capture(page, "preview-warning");
  await done(page);
}

async function p7p1b_r3_9(cluster) {
  const page = await workspace();
  await replaceSource(page, cluster + example);
  await button(page, "Check").click();
  const problem = page.getByText(/VL0101/).first();
  await problem.waitFor();
  const mark = page.locator(".cm-line .problem").first();
  assert((await mark.boundingBox()).width > 0, "invisible mark");
  await problem.click();
  assert.equal(await caret(page), 0);
  await capture(page, cluster === "\u0301" ? "leading-mark" : "leading-joiner");
  await done(page);
}

async function p7p1b_r3_10(page) {
  await page.getByRole("status").filter({ hasText: /^Ready$/ }).waitFor();
  await page.clock.runFor(1400);
  assert.deepEqual(await ops(page), ["inspect"]);
}

async function p7p1b_r4_1() {
  const page = await workspace();
  await pause(page);
  await page.evaluate(() => { window.hold = true; });
  await replaceSource(page, "bad");
  await page.clock.runFor(710);
  await page.waitForFunction(() => window.releaseCheck);
  await replaceSource(page, example + "\n# newest");
  await page.evaluate(() => { window.hold = false; });
  await page.keyboard.press("ControlOrMeta+Enter");
  assert(await page.evaluate(() => window.retired.has(window.checkWorker)), "stale automatic Check still running");
  await page.locator("#output").filter({ hasText: "= 9" }).waitFor();
  await page.clock.runFor(710);
  assert.deepEqual(await ops(page), ["check", "check", "inspect", "accept"]);
  await done(page);
}

async function r_web_04_panels(width) {
  const page = await visit();
  const phone = width === 390;
  const first = phone ? "Code" : "Check";
  await page.setViewportSize({ width, height: phone ? 844 : 900 });
  const shot = name => capture(page, "panels-" + width + "-" + name);
  async function panel(name) {
    const selected = page.getByRole("tab", { selected: true });
    assert.equal(await selected.innerText(), name);
    assert.deepEqual(await page.locator('[role=tab][tabindex="0"]').allInnerTexts(), [name]);
    assert.equal(await page.locator('[role=tabpanel]:visible').getAttribute("aria-labelledby"), "tab-" + name);
    assert.equal(await selected.getAttribute("aria-controls"), name === "Code" ? "code" : "panel");
  }
  async function menu(name) {
    if (phone) await button(page, "More").click();
    await button(page, name).click();
  }
  const focused = selector => page.evaluate(s => document.activeElement.matches(s), selector);
  await card(page).click();
  await editor(page).waitFor();
  await button(page, "Got it").click();
  await panel(first);
  await shot("open");
  if (phone) {
    await page.setViewportSize({ width: 768, height: 844 });
    await page.locator("#tab-Code").waitFor({ state: "detached" });
    await panel("Check");
    await page.setViewportSize({ width: 767, height: 844 });
    await page.locator("#tab-Code").waitFor();
    await panel("Code");
    await page.setViewportSize({ width, height: 844 });
  }
  await tab(page, "Trace");
  await button(page, "Gallery").click();
  await card(page).waitFor();
  assert.equal(await page.getByRole("tab").count(), 0);
  await shot("gallery");
  await page.locator(".demo-card").first().click();
  await panel("Preview");
  await shot("demo");
  await button(page, "Gallery").click();
  await card(page).click();
  await editor(page).waitFor();
  await panel(first);

  // Hold the preflight across a later selection. The actual Run must finish behind it.
  await page.evaluate(() => { window.hold = true; });
  await button(page, "Run").click();
  await page.waitForFunction(() => window.releaseCheck);
  await panel("Run");
  assert(await focused("header .primary"));
  await shot("run");
  await tab(page, "Trace");
  await page.evaluate(() => { window.hold = false; window.releaseCheck(); });
  await page.getByRole("status").filter({ hasText: "Run finished" }).waitFor();
  await panel("Trace");
  await shot("trace");
  await tab(page, "Run");
  await page.locator("#output").waitFor();

  if (phone) await tab(page, "Code");
  await replaceSource(page, "bad");
  await page.getByRole("status").filter({ hasText: "Check · problems found" }).waitFor();
  await panel(first);
  assert(await editor(page).evaluate(el => el.getRootNode().activeElement === el), "automatic Check took editor focus");
  await shot("automatic");
  await tab(page, "Run");
  await page.getByLabel("Input (JSON)").press("Control+Shift+Enter");
  await page.getByText("Problems found", { exact: true }).first().waitFor();
  await panel("Check");
  assert(await focused("#tab-Check"), "Check removed the focused Run input");
  await shot("focus");
  await page.evaluate(() => { window.hold = true; delete window.releaseCheck; });
  await page.keyboard.press("Control+Enter");
  await page.waitForFunction(() => window.releaseCheck);
  await panel("Run");
  assert(await focused("#tab-Check"), "the focused tab survived the move");
  await page.keyboard.press("Escape");
  await page.getByText(/Run stopped by the user/).waitFor();
  await shot("escape");
  await page.keyboard.press("ArrowRight");
  await panel("Trace");
  assert(await focused("#tab-Trace"));
  await page.keyboard.press("Home");
  await panel(first);
  await page.keyboard.press("End");
  await panel("Preview");
  await page.evaluate(() => { window.hold = false; });
  await menu("Check");
  await page.locator("#panel .row").first().click();
  await panel(first);
  assert(await editor(page).evaluate(el => el.getRootNode().activeElement === el));
  await shot("jump");
  await tab(page, "Lock");
  await menu("Reset");
  await button(page, "Reset this file").click();
  await panel(first);
  await editor(page).filter({ hasText: "Multiply" }).waitFor();
  await shot("reset");
  assert(await focused("header button"), "Reset should preserve focus on its menu trigger");

  const editorFocused = () => editor(page).evaluate(el => el.getRootNode().activeElement === el);
  await button(page, "Undo reset").press("Enter");
  await editor(page).filter({ hasText: "bad" }).waitFor({ state: "attached" });
  assert(await editorFocused(), "Undo with visible editor");
  await shot("undo");
  await replaceSource(page, "# undo\n" + example);
  await menu("Reset");
  await button(page, "Reset this file").click();
  await tab(page, "Trace");
  await button(page, "Undo reset").press("Enter");
  await editor(page).filter({ hasText: "# undo" }).waitFor({ state: "attached" });
  await panel("Trace");
  assert(phone ? await focused("#tab-Trace") : await editorFocused(), "Undo on Trace");
  await shot("undo-trace");

  // Undo during Reset's asynchronous editor import must leave just the restored editor.
  await menu("Reset");
  await button(page, "Reset this file").evaluate(async reset => {
    reset.click();
    await Promise.resolve();
    const undo = [...document.querySelectorAll("button")].find(b => b.textContent === "Undo reset");
    undo.focus();
    undo.click();
  });
  await editor(page).filter({ hasText: "# undo" }).waitFor({ state: "attached" });
  assert.equal(await editor(page).count(), 1, "rapid Undo created two editors");
  await menu("Reset");
  await button(page, "Reset this file").click();

  await replaceSource(page, example.replace("Multiply", "Please multiply"));
  const paste = page.getByRole("region", { name: "Paste build" });
  const reply = paste.getByLabel("Assistant reply");
  async function beginPaste() {
    await menu("Build");
    await button(page, "Paste prompt").click();
    await reply.waitFor();
  }
  await beginPaste();
  assert.equal(await page.getByRole("tab").count(), 0);
  await shot("paste");
  await button(paste, "Cancel").press("Enter");
  await panel(phone ? "Lock" : "Check");
  assert(await focused(phone ? "#tab-Lock" : "#tab-Check"), "Cancel with requirement");
  await shot("cancel");
  await tab(page, "Trace");
  await beginPaste();
  await button(paste, "Cancel").press("Enter");
  await panel("Trace");
  assert(await focused("#tab-Trace"), "Cancel without requirement");
  await shot("cancel-trace");

  await beginPaste();
  const submits = async () => (await ops(page)).filter(op => op === "paste_submit").length;
  async function verify(body, count) {
    await reply.fill(JSON.stringify({ body }));
    await page.evaluate(() => { window.holdPaste = true; delete window.releasePaste; });
    await button(paste, "Verify reply").press("Enter");
    await page.waitForFunction(() => window.releasePaste);
    const verifying = button(paste, "Verifying…");
    await verifying.waitFor();
    assert(await verifying.isDisabled());
    await page.keyboard.press("Enter");
    assert.equal(await submits(), count, "double activation submits once");
    if (count === 1) await shot("verifying");
    await page.evaluate(() => { window.holdPaste = false; window.releasePaste(); });
  }
  await verify("return x * 3", 1);
  await paste.getByRole("alert").filter({ hasText: "Previous reply refused: VL0503" }).waitFor();
  assert(await focused(".paste-panel :focus"), "Refused reply keeps paste focus");
  await shot("refused");
  await verify("return x * 2", 2);
  await button(page, "Revert to previous lock").waitFor();
  await panel("Lock");
  assert(await focused("#tab-Lock"), "Verified reply focuses Lock");
  await shot("verified");
  await done(page);
}

async function p7p1b_r4_2(width) {
  const page = await workspace();
  if (width === 390) await page.setViewportSize({ width, height: 844 });
  await page.evaluate(() => { window.hold = true; });
  await button(page, "Run").click();
  await page.waitForFunction(() => window.releaseCheck);
  const run = page.locator("header .primary");
  assert.equal(await run.innerText(), "Cancel");
  assert.equal(await page.getByRole("tab", { selected: true }).innerText(), "Run");
  if (width === 1440) assert(await button(page, "Check").isVisible());
  await capture(page, "r4-preflight-" + width);
  await run.click();
  await page.getByText(/Run stopped by the user/).waitFor();
  await page.evaluate(() => { window.hold = false; window.releaseCheck(); });
  await page.waitForFunction(() => window.restarted);
  assert.deepEqual(await ops(page), ["check"]);
  await capture(page, "r4-stopped-" + width);
  await done(page);
}

async function p7p1b_r4_3() {
  const page = await workspace();
  await page.clock.install({ time: new Date("2026-01-01") });
  await page.clock.pauseAt(new Date("2026-01-01T00:00:01Z"));
  await replaceSource(page, example + "\n# old edit");
  await page.evaluate(h => { window.holdPreview = true; location.hash = h; }, sharedHash("# A\n" + example, lock));
  await button(page, "Discard changes").click();
  await page.waitForFunction(() => window.previewHeld);
  await page.clock.runFor(750);
  // Gate fix: following B cancels the held A, whose load releases the Worker slot once its restarted Worker answers;
  // B reserves the slot only after fetching and hashing its assets. On a slow runner the release came first, and the
  // old edit's due Check ran in the gap. Hold that answer until B has hashed every asset (it reserves in the same task),
  // so the slot stays reserved from A's load to B's, as when the newer link is chosen promptly.
  await page.evaluate(h => { window.holdInit = true; window.digests = 0; window.holdPreview = false; location.hash = h; },
    sharedHash("# B\n" + example, lock));
  await button(page, "Discard changes").click();
  await page.waitForFunction(n => window.digests >= n && window.releaseInit, Object.keys(base.sha256).length);
  await page.evaluate(() => { window.holdInit = false; window.releaseInit(); });
  await page.locator(".cm-line").filter({ hasText: "# B" }).waitFor();
  assert.deepEqual(await ops(page), ["inspect", "inspect"]);
  await done(page);
}

async function p7p1b_r4_4() {
  const page = await workspace();
  await page.evaluate(() => { window.hold = true; });
  await button(page, "Check").click();
  await page.waitForFunction(() => window.releaseCheck);
  await button(page, "Gallery").click();
  await replaceSource(page, example + "\n# do not discard");
  await page.evaluate(() => { window.hold = false; window.releaseCheck(); });
  await button(page, "Stay").or(button(page, "Start empty")).waitFor();
  assert(await button(page, "Stay").isVisible(), "Gallery discarded an edit made while waiting");
  await capture(page, "r4-guard");
  await button(page, "Stay").click();
  assert.match(await editor(page).innerText(), /do not discard/);
  await done(page);
}

async function p7p1b_r4_5() {
  const page = await visit();
  // Hold the end of the real decompression stream until the newer choice has opened.
  await page.evaluate(h => {
    const Native = window.DecompressionStream;
    window.DecompressionStream = class extends Native {
      get readable() {
        return super.readable.pipeThrough(new TransformStream({
          flush: () => new Promise(resolve => { window.finishInflate = resolve; }),
        }));
      }
    };
    location.hash = h;
  }, sharedHash(example, lock));
  await page.waitForFunction(() => window.finishInflate);
  await button(page, "Start empty").click();
  await editor(page).waitFor();
  await page.evaluate(async () => {
    window.finishInflate();
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  assert.equal(await page.locator(".title").innerText(), "Untitled");
  assert.deepEqual(await ops(page), []);
  await done(page);
}

async function p7p1b_r5_2() {
  const page = await workspace();
  await pause(page);
  await replaceSource(page, "bad");
  await page.evaluate(() => { window.hold = true; });
  await button(page, "Run").click();
  await page.waitForFunction(() => window.releaseCheck);
  await page.evaluate(() => { window.preflight = window.checkWorker; });
  await replaceSource(page, example + "\n# fixed");
  assert(!await page.evaluate(() => window.retired.has(window.preflight)), "edit cancelled build Worker during Run preflight");
  assert.equal(await page.locator("header .primary").innerText(), "Cancel");
  await page.evaluate(() => { window.hold = false; window.releaseCheck(); });
  await page.locator("#output").filter({ hasText: "= 9" }).waitFor();
  await page.clock.runFor(710);
  assert.deepEqual(await ops(page), ["check", "check", "inspect", "accept"]);
  assert(!await page.evaluate(() => window.retired.has(window.preflight)), "build Worker retired unexpectedly");
  await done(page);
}

async function verifiedGalleryLessonAndPanels() {
  const manifest = structuredClone(site.manifest);
  const pricing = manifest.gallery.find(pin => pin.goal === "Pricing");
  pricing.lesson = "A different verified lesson.";
  pricing.panels = ["Run", "Lock"];
  repin(JSON.stringify(manifest));
  try {
    const page = await visit();
    const button = page.locator(".card", { hasText: "pricing.velme" });
    await button.waitFor();
    assert.deepEqual(await button.locator("span").allTextContents(), [pricing.lesson, "Run · Lock"]);
    await done(page);
  } finally { site.state.replace.clear(); }
}

async function main() {
  await verifiedGalleryLessonAndPanels();
  const page = await visit();
  await card(page).waitFor();
  assert.equal(await page.locator(".card").count(), site.manifest.gallery.length);
  assert(!site.hits.some(path => path.startsWith("/assets/editor-")));
  await axe(page, "Gallery");
  await capture(page, "01-gallery");
  await card(page).click();
  await editor(page).waitFor();
  assert.equal(await page.evaluate(() => document.querySelector(".editor").shadowRoot.adoptedStyleSheets.length > 0), true);
  assert.equal((await page.locator(".cm-line").allTextContents()).join("\n").trim(), (await readFile(source, "utf8")).trim());
  await capture(page, "02-hint");
  await button(page, "Got it").click();
  await button(page, "Check").click();
  await page.getByText("No problems").waitFor();
  await axe(page, "Check");
  await capture(page, "03-check");
  await button(page, "Run").click();
  await page.locator("#output").waitFor();
  assert.equal(await page.locator("#output").innerText(), "Main(4) = 9");
  // The picked card's own Check (D-379), then the button's, then the Run's preflight.
  assert.deepEqual(await ops(page), ["inspect", "check", "check", "check", "inspect", "accept"]);
  await axe(page, "Run");
  await capture(page, "04-run");
  await tab(page, "Trace");
  assert.deepEqual(await page.locator("summary").allTextContents(), ["Double(4)", "AddOne(8)"]);
  await axe(page, "Trace");
  await capture(page, "05-trace");
  await tab(page, "Lock");
  await clean(page);
  await page.getByText("Double · locked").click();
  assert.match(await page.locator("details[open]").innerText(), /Verified artifact b3:[0-9a-f]{64}/);
  await axe(page, "Lock");
  await capture(page, "06-lock");
  await tab(page, "Preview");
  await button(page, "Preview requests").click();
  await page.getByText(/prepared_count/).waitFor();
  await axe(page, "Preview");
  await capture(page, "07-preview");
  await button(page, "Share").click();
  assert.equal(await page.getByLabel("Project link").inputValue(), site.origin + "/#gallery=" + encodeURIComponent(source));
  await button(page, "Close").click();
  await clean(page);

  await tab(page, "Check");
  await editor(page).click();
  await page.keyboard.press("Control+End");
  await page.clock.install({ time: new Date("2026-01-01T00:00:00Z") });
  await page.clock.pauseAt(new Date("2026-01-01T00:00:01Z"));
  await page.evaluate(() => { window.events = []; window.hold = true; });
  await page.keyboard.insertText("\nbad");
  await page.clock.runFor(700);
  await page.waitForFunction(() => window.releaseCheck);
  await capture(page, "17-checking");
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Shift+Home");
  await page.keyboard.insertText("# edit");
  await page.keyboard.insertText(" again");
  await page.evaluate(() => { window.last = performance.now(); window.hold = false; window.releaseCheck(); });
  await page.locator("footer").filter({ hasText: "Edited" }).waitFor();
  await page.clock.runFor(699);
  assert.deepEqual(await ops(page), ["check"]);
  assert.equal(await page.getByText(/VL0101|No problems/).count(), 0, "stale check");
  await page.clock.runFor(1);
  await page.getByText("No problems").waitFor();
  const delay = await page.evaluate(() => window.events[1].at - window.last);
  assert.equal(delay, 700);
  await currentVerdict(page);
  await page.clock.runFor(750);
  await page.clock.resume();
  assert.deepEqual(await ops(page), ["check", "check"]);

  await button(page, "Share").click();
  await page.getByRole("dialog").waitFor();
  const link = new URL(await page.getByLabel("Project link").inputValue());
  assert.equal(link.origin + link.pathname + link.search, site.origin + "/");
  assert.match(link.hash, /^#project=[\w-]+$/);
  await capture(page, "08-share");
  const download = page.waitForEvent("download");
  await button(page, "Download project (.zip)").click();
  const path = await (await download).path();
  const imported = await visit("", true);
  await imported.locator("input[type=file]").setInputFiles(path);
  const shared = await visit(link.hash, true);
  for (const copy of [shared, imported]) {
    await copy.getByText(/Untrusted project/).waitFor();
    await editor(copy).waitFor();
    assert.equal(await editor(copy).innerText(), await editor(page).innerText());
    await capture(copy, "19-untrusted");
    await p7p1b_r3_10(copy);
    await button(copy, "Got it").click();
    await button(copy, "Run").click();
    await copy.locator("#output").waitFor();
    assert.equal(await copy.locator("#output").innerText(), "Main(4) = 9");
    await clean(copy);
    await copy.close();
  }
  await button(page, "Close").click();
  await clean(page);
  await button(page, "Gallery").click();
  await capture(page, "09-leave");
  await button(page, "Stay").click();
  await button(page, "Reset").click();
  await capture(page, "10-reset");
  await button(page, "Reset this file").click();
  assert(!(await editor(page).innerText()).includes("# edit"));
  await button(page, "Undo reset").click();
  await clean(page);
  assert((await editor(page).innerText()).includes("# edit"));
  await button(page, "Settings").click();
  await capture(page, "11-settings");
  await button(page, "Close").click();
  await clean(page);
  await button(page, "Shortcuts").click();
  await capture(page, "12-shortcuts");
  await button(page, "Close").click();
  await clean(page);
  await editor(page).click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText((await readFile(source, "utf8")).replace("Multiply", "Change"));
  await clean(page);
  await page.keyboard.press("Control+Enter");
  await page.getByText("Needs build", { exact: true }).waitFor();
  await capture(page, "13-needs-build");
  await tab(page, "Lock");
  await clean(page);
  await page.getByText("Double · needs build").waitFor();
  await clean(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await capture(page, "14-mobile-lock");
  await tab(page, "Code");
  await axe(page, "Code");
  await capture(page, "15-mobile-code");
  await button(page, "More").click();
  await capture(page, "16-mobile-menu");
  await button(page, "Close").click();
  await clean(page);
  await clean(page);
  await page.close();
  await controls();

  await refused(m => {
    m.gallery = Array.from({ length: 21 }, (_, i) => {
      const item = structuredClone(m.gallery[0]);
      item.source = source.replace(".velme", i + ".velme");
      item.sha256[item.source] = item.sha256[source];
      delete item.sha256[source];
      return item;
    });
  }, "manifest");
  await refused(m => { m.gallery[0].input = JSON.parse("[".repeat(129) + "0" + "]".repeat(129)); }, "asset");
  await refused(m => { delete m.gallery[0].sha256[source]; }, "manifest");
  const key = site.manifest.gallery[0].sha256[source];
  site.state.replace.set("/assets/gallery-" + key + ".txt", "tampered");
  await refused(() => {}, "asset");
  for (const [field, size] of [["source", 262145], ["lock", 4194304]]) {
    const bytes = Buffer.alloc(size, 32);
    const hash = digest(bytes);
    const path = "assets/gallery-" + hash + ".txt";
    site.files.set("/" + path, bytes);
    await refused(m => { m.gallery[0].sha256[m.gallery[0][field]] = hash; m.sha256[path] = hash; }, "asset");
    site.files.delete("/" + path);
  }
}

try {
  p7p1b_r1_1();
  await main();
  for (const width of [1440, 390]) await r_web_04_panels(width);
  await p7p1b_r4_1();
  for (const width of [1440, 390]) await p7p1b_r4_2(width);
  await ac_web_02_input();
  await p7p1b_r4_3();
  await p7p1b_r4_4();
  await p7p1b_r4_5();
  await p7p1b_r5_2();
  await p7p1b_r3_1();
  for (const dir of ["..", "CON"]) await p7p1b_r3_2(dir);
  await p7p1b_r3_3();
  await p7p1b_r3_4();
  await p7p1b_r3_5();
  await p7p1b_r3_6();
  await p7p1b_r3_7();
  await p7p1b_r3_8();
  for (const cluster of ["\u0301", "\u200d"]) await p7p1b_r3_9(cluster);
  await p7p1b_r2_2();
  await p7p1b_r2_3();
  await p7p1b_r2_4();
  for (const kind of ["missing", "corrupt", "compact", "duplicate", "CON.velme", "math.v2.velme"]) {
    await p7p1b_r2_5(kind);
  }
  for (const active of [false, true]) await p7p1b_r2_10(active);
  for (const cluster of [" \u0301", "😀"]) await p7p1b_r2_14(cluster);
  await p7p1b_r1_3();
  await p7p1b_r1_4();
  await p7p1b_r1_5();
  await p7p1b_r1_6();
  await p7p1b_r1_7();
  await p7p1b_r1_8();
  await p7p1b_r1_9();
  await p7p1b_r1_10();
  await p7p1b_r1_11();
  await p7p1b_r1_12();
  await p7p1b_r1_13();
  await p7p1b_r1_14();
  await p7p1b_r1_15();
  await p7p1b_r1_16();

  assert.deepEqual(errors, []);
} catch (error) {
  console.error(errors.slice(0, 3), error);
  process.exitCode = 1;
} finally {
  await browser.close();
  site.server.close();
  clearTimeout(deadline);
}
