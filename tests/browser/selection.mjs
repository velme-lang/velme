// The selected problem (R-WEB-06, R-WEB-07, R-WEB-15, D-368) and its locked record (AC-WEB-14) in the shipped site, at 1440
// and 390 px.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { deflateRawSync } from "node:zlib";
import { join } from "node:path";
import { chromium } from "playwright-core";
import { serve } from "./pages.mjs";

const watchdog = setTimeout(() => { console.error("selection deadline"); process.exit(1); }, 120_000);
const site = await serve(process.argv[2]);
const browser = await chromium.launch();
const errors = [];

// Enables the direct Build dialog. No key here is real, and a refused Build sends nothing.
const tuple = {
  id: "anthropic-messages-haiku-5-5", provider: "anthropic", url: "https://api.anthropic.com/v1/messages", model: "claude-haiku-5-5",
  codec: "messages", credential: "api_key", prerequisites: "Fixture", headers: [["anthropic-version", "2023-06-01"],
    ["anthropic-dangerous-direct-browser-access", "true"], ["content-type", "application/json"]],
  evidence: { sha256: "0".repeat(64), preflight_ok: true, generation_ok: true, output_tokens_cap: 256 },
};

// Stage 0 is private to the page, so the served controller also lists every row the reducer commits.
function countCommits() {
  const digest = (bytes, encoding) => createHash("sha256").update(bytes).digest(encoding);
  const path = "/" + site.manifest.controller;
  const shipped = site.files.get(path);
  const counted = shipped.toString()
    .replace(/(case`select_row`:)return(\{\.\.\.\w+,row:(\w+\.row)\})/, "$1return(window.commits??=[]).push($3),$2");
  assert.notEqual(counted, shipped.toString(), "the select_row reducer moved");
  const manifest = structuredClone(site.manifest);
  manifest.sha256[path.slice(1)] = digest(counted, "hex");
  manifest.providers = { tuples: [tuple] };
  const json = JSON.stringify(manifest);
  const html = site.files.get("/index.html").toString();
  const pinned = html.replace(digest(shipped, "base64"), digest(counted, "base64"))
    .replace(digest(site.files.get("/manifest.json"), "hex"), digest(json, "hex"));
  for (const [name, bytes] of [[path, counted], ["/manifest.json", json], ["/index.html", pinned]]) site.state.replace.set(name, bytes);
}

function observe() {
  window.commits = [];
  window.said = [];
  window.f8 = [];
  addEventListener("keydown", e => { if (e.key === "F8") window.f8.push([e.metaKey, e.ctrlKey, e.altKey]); }, true);
  let last = "";
  // Record what the polite status line newly says. Its removal is silent.
  new MutationObserver(() => {
    const text = document.querySelector(".problem-status")?.textContent ?? "";
    if (text && text !== last) window.said.push(text);
    last = text;
  }).observe(document, { subtree: true, childList: true, characterData: true });
  // Each change of the notice beside the problem.
  window.notices = [];
  let notice = "";
  new MutationObserver(() => {
    const region = document.querySelector(".shell-notice");
    const text = [...region?.childNodes ?? []].filter(node => node.nodeType === Node.TEXT_NODE).map(node => node.data).join("");
    if (text && text !== notice) window.notices.push(text);
    notice = text;
  }).observe(document, { subtree: true, childList: true, characterData: true });
  // The shell lane: every submitted step, and one reply that can be held or broken. A held one outlives the 100 ms watchdog.
  const lane = window.lane = { steps: [], hold: false };
  const schedule = window.setTimeout;
  window.setTimeout = (fn, ms, ...rest) => schedule(fn, ms === 100 && lane.hold ? 60_000 : ms, ...rest);
  const Worker = window.Worker;
  window.Worker = class extends Worker {
    constructor(url, options) {
      super(url, options);
      if (options.name !== "shell") return;
      this.shell = true;
      this.addEventListener("message", event => {
        if (event.data.op !== "step" || this.warmup) return;
        const mode = lane.mode;
        lane.mode = undefined;
        if (mode === "timeout") return event.stopImmediatePropagation();
        if (mode === "worker") event.data.reply = null;
        if (mode === "refuse") event.data.reply[event.data.reply.length - 1] = 32;
        if (!lane.hold) return;
        event.stopImmediatePropagation();
        const deliver = this.onmessage;
        lane.release = () => { delete lane.release; deliver(event); };
      });
    }
    postMessage(data, transfers) {
      if (this.shell && data.op === "step") {
        const view = new DataView(data.frame.buffer);
        const fields = [];
        for (let at = 0; at < data.frame.length; at += 4 + view.getUint32(at, true)) {
          fields.push(JSON.parse(new TextDecoder().decode(data.frame.slice(at + 4, at + 4 + view.getUint32(at, true)))));
        }
        this.warmup = fields[0].event === "0";
        if (!this.warmup) lane.steps.push([fields[0].demo, fields[2].value]);
      }
      if (["check", "inspect"].includes(data.op) && (window.patch || window.hold === data.op)) {
        const deliver = this.onmessage;
        const held = window.hold === data.op;
        this.onmessage = event => {
          const reply = window.patch ? { data: window.patchReply(event.data) } : event;
          if (held) window.held = true;
          else deliver.call(this, reply);
        };
      }
      super.postMessage(data, transfers);
    }
  };
  window.patchReply = data => {
    const copy = { ...data };
    let patched = 0;
    for (const [key, value] of Object.entries(copy)) {
      if (typeof value !== "string" || !value.includes('"diagnostics"')) continue;
      copy[key] = JSON.stringify({ ...JSON.parse(value), status: "failed", diagnostics: window.patch });
      patched++;
    }
    window.patched = patched;
    return copy;
  };
}

const base = site.manifest.gallery[0];
const asset = field => site.files.get("/assets/gallery-" + base.sha256[base[field]] + ".txt").toString();
const example = asset("source");
const captures = process.env.VELME_CAPTURE;
const line = "I didn't expect `bad` here — I was looking for `goal`, `language` or `type`.";

async function visit(width) {
  const phone = width === 390;
  const context = await browser.newContext({ viewport: { width, height: phone ? 844 : 900 }, reducedMotion: phone ? "reduce" : "no-preference" });
  const page = await context.newPage();
  page.setDefaultTimeout(6000);
  page.on("pageerror", e => errors.push(String(e)));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  await page.addInitScript(observe);
  await page.addInitScript({ path: "tests/browser/node_modules/axe-core/axe.min.js" });
  const shot = async name => { if (captures) await page.screenshot({ path: join(captures, `selection-${width}-${name}.png`) }); };
  const button = (name, scope = page) => scope.getByRole("button", { name, exact: true });
  const tab = name => page.getByRole("tab", { name, exact: true }).click();
  const status = text => page.getByRole("status").filter({ hasText: text }).waitFor();
  const menu = async name => {
    if (phone) await button("More").click();
    await button(name).click();
  };
  const row = index => page.locator("#panel .row").nth(index);
  // Layout shares the queue, so once its step has settled every earlier row has too.
  const commits = () => page.evaluate(async () => {
    if (await window.velme.shell.layout.submit(55) !== "committed") throw Error("queue barrier");
    return window.commits.length;
  });
  const said = () => page.evaluate(() => window.said.splice(0));
  const problemStatus = page.locator(".problem-status");
  // What the status line says now. Its row can be there with nothing to say.
  const saying = async () => await problemStatus.count() ? problemStatus.innerText() : "";
  const settled = () => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve, 20))));
  const edit = async text => {
    if (phone) await tab("Code");
    await page.locator(".cm-content").click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.insertText(text);
  };
  // The editor's caret line, counted from 0.
  const caret = () => page.locator(".cm-content").evaluate(el => {
    const { focusNode } = el.getRootNode().getSelection();
    return [...el.querySelectorAll(".cm-line")].findIndex(line => line.contains(focusNode));
  });
  const editing = () => page.locator(".cm-content").evaluate(el => el.getRootNode().activeElement === el);
  // Wait for this report's own rows, not the ones it replaces.
  const check = async count => {
    await page.evaluate(() => { window.replaced = document.querySelector("#panel .row"); });
    await page.keyboard.press("ControlOrMeta+Shift+Enter");
    await page.waitForFunction(count => !window.replaced?.isConnected && document.querySelectorAll("#panel .row").length === count, count);
    await status("Check · problems found");
  };
  const highlighted = async panel => {
    if (panel) await tab(panel);
    return page.locator("#panel .row").evaluateAll(rows => rows.flatMap((row, i) => row.getAttribute("aria-current") === "true" ? [i] : []));
  };
  // The editor is where the press left it, the row is marked and the status line says it once.
  async function chose(index, count, panel = "Check") {
    await problemStatus.filter({ hasText: `Problem ${index + 1} of ${count}: ` }).waitFor();
    assert(await editing(), "the editor takes the focus");
    const at = await caret();
    assert.deepEqual(await highlighted(phone && panel), [index]);
    return at;
  }
  const suspend = () => page.evaluate(async () => {
    window.dispatchEvent(new PageTransitionEvent("pagehide", { persisted: true }));
    await new Promise(resolve => setTimeout(resolve, 20));
    window.dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
  });
  const project = async () => {
    await page.locator(".card", { hasText: "double_then_add_one.velme" }).click();
    await page.locator(".cm-content").waitFor();
    // The card's own check (D-379) ends first: a Check pressed while it runs cancels it (R-WEB-08).
    await status("Check finished");
  };

  await page.goto(site.origin);
  await page.waitForFunction(() => window.velme?.manifest);
  await project();
  await button("Got it").click();
  return { phone, context, page, shot, button, tab, status, menu, row, commits, said, problemStatus, saying, settled, edit, caret, editing, check,
    highlighted, chose, suspend, project };
}

async function selection(width) {
  const { phone, context, page, shot, button, tab, status, menu, row, commits, said, problemStatus, saying, settled, edit, caret, editing,
    check, highlighted, chose, suspend, project } = await visit(width);
  await edit("bad\nbad\nbad");
  await check(3);
  assert.deepEqual(await highlighted(), []);
  await shot("none");

  // A click, then F8: the walk goes on from the clicked row (defect 3).
  await row(1).click();
  assert.equal(await problemStatus.innerText(), "Problem 2 of 3: " + line);
  assert.equal(await commits(), 1);
  assert.equal(await page.locator("footer [role=status]").count(), 2, "no further live region");
  if (phone) await shot("clicked");
  assert.equal(await chose(1, 3), 1);
  if (!phone) await shot("clicked");
  else await shot("clicked-list");
  // Not colour alone: the bar is wider than the border of the other rows.
  const bars = await page.locator("#panel .row").evaluateAll(rows => rows.map(row => parseFloat(getComputedStyle(row).borderLeftWidth)));
  assert(bars[1] >= bars[0] + 3 && bars[0] === bars[2], "side bar " + bars);
  const text = await page.locator("#panel .row").evaluateAll(rows => rows.map(row => {
    const range = document.createRange();
    range.selectNodeContents(row);
    return Math.round(range.getBoundingClientRect().left);
  }));
  assert.equal(new Set(text).size, 1, "the bar moves no text");
  const violations = await page.evaluate(async () => (await window.axe.run(document, { runOnly: { type: "tag",
    values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] } })).violations.map(v => [v.id, v.nodes.map(n => n.target)]));
  assert.deepEqual(violations, [], "axe");
  assert.deepEqual(await said(), ["Problem 2 of 3: " + line]);
  await page.keyboard.press("F8");
  assert.equal(await chose(2, 3), 2);
  await page.keyboard.press("F8");
  assert.equal(await chose(0, 3), 0, "wraps around");
  await page.keyboard.press("Shift+F8");
  assert.equal(await chose(2, 3), 2, "wraps back");
  assert.equal(await commits(), 4);
  assert.equal((await said()).length, 3);

  // The selected row again: the editor moves and it is said again, but nothing is committed.
  if (phone) await tab("Code");
  await page.locator(".cm-line").first().click();
  assert.equal(await caret(), 0);
  if (phone) await tab("Check");
  await row(2).click();
  await settled();
  assert.equal(await chose(2, 3), 2);
  assert.equal(await commits(), 4, "the same row commits nothing");
  assert.equal((await said()).length, 1);

  // Another report for the same revision retires the row, and F8 starts again (defect 2).
  for (const [key, index] of [["F8", 0], ["Shift+F8", 2]]) {
    await check(3);
    assert.deepEqual(await highlighted(), []);
    assert.equal(await saying(), "", "said until its row is gone");
    await page.keyboard.press(key);
    assert.equal(await chose(index, 3), index, key + " after a new report");
  }
  await said();

  // A held key moves at each repeat, stays quiet, and commits its last row once.
  let before = await commits();
  for (let i = 0; i < 4; i++) {
    await page.keyboard.down("F8");
    await settled();
    assert.equal(await caret(), i % 3, "repeat " + i);
    assert.equal(await saying(), "");
  }
  assert.equal(await commits(), before, "nothing commits during the hold");
  assert.deepEqual(await highlighted(phone && "Check"), [0], "a hold shows its row at once");
  await page.keyboard.down("F8");
  await page.keyboard.up("F8");
  assert.equal(await chose(1, 3), 1);
  assert.equal(await commits(), before + 1);
  assert.deepEqual(await said(), ["Problem 2 of 3: " + line]);
  await page.keyboard.down("F8");
  await page.evaluate(() => { window.dispatchEvent(new Event("blur")); });
  assert.equal(await chose(2, 3), 2);
  assert.equal(await commits(), before + 2, "blur commits");
  await page.keyboard.down("F8");
  await page.keyboard.up("F8");
  await settled();
  assert.equal(await commits(), before + 2, "the rest of that hold does nothing");
  assert.deepEqual(await highlighted(phone && "Check"), [2]);

  // An edit, a new report, a reset or suspending the page ends the hold without a commit.
  before = await commits();
  const leave = {
    edit: async () => { await page.keyboard.insertText(" "); await status("Edited"); },
    report: () => check(3),
    reset: async () => { await menu("Reset"); await button("Reset this file").click(); },
    suspend: () => suspend(),
  };
  for (const [name, end] of Object.entries(leave)) {
    await edit("bad\nbad\nbad");
    await check(3);
    await page.keyboard.down("F8");
    await page.keyboard.down("F8");
    await settled();
    assert.equal(await caret(), 1, name + " reached the hold");
    await end();
    if (name === "report") {
      await page.keyboard.down("F8");
      await settled();
      assert.deepEqual(await highlighted(), [], "a repeat starts no new hold");
    }
    await page.keyboard.up("F8");
    await settled();
    assert.equal(await commits(), before, name + " during a hold");
    assert.equal(await saying(), "");
  }
  await said();

  // Suspending the page retires nothing, because the report is still true.
  await page.keyboard.press("F8");
  assert.equal(await chose(2, 3), 2, "F8 goes on from the row the editor reached");
  await commits();
  await suspend();
  assert.match(await saying(), /^Problem 3 of 3: /);
  assert.deepEqual(await highlighted(phone && "Check"), [2]);
  // Suspending during a hold brings the committed row back without saying it again.
  before = await commits();
  await said();
  await page.keyboard.down("F8");
  await settled();
  assert.equal(await caret(), 0);
  await suspend();
  await page.keyboard.up("F8");
  await settled();
  assert.deepEqual(await highlighted(phone && "Check"), [2]);
  assert.equal(await commits(), before);
  assert.deepEqual([await saying(), await said()], ["", []]);

  // Only a plain or shifted F8 moves. With another modifier the key-up may never come.
  await page.evaluate(() => { window.f8 = []; });
  if (phone) await tab("Code");
  for (const key of ["Meta", "Control", "Alt"]) await page.keyboard.press(key + "+F8");
  await settled();
  assert.deepEqual(await page.evaluate(() => window.f8), [[true, false, false], [false, true, false], [false, false, true]]);
  assert.equal(await caret(), 0);
  assert.equal(await commits(), before);
  assert.deepEqual(await highlighted(phone && "Check"), [2]);

  // A focused row that a new report removes hands its focus to the visible tab. Other focus stays.
  await edit("bad\nbad\nbad");
  await check(3);
  await row(1).focus();
  await check(3);
  assert.equal(await page.evaluate(() => document.activeElement.id), "tab-Check");
  await shot("focus");
  await button("Run").focus();
  await check(3);
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Run");

  // Cancelling a Preview restarts the Worker. The Check report is still true, so its row stays selected.
  await row(0).click();
  await chose(0, 3);
  await tab("Preview");
  await page.evaluate(() => { window.hold = "inspect"; });
  await button("Preview requests").click();
  await page.waitForFunction(() => window.held);
  await button("Cancel").click();
  await status("Preview stopped by the user");
  await page.evaluate(() => { window.hold = ""; });
  assert.match(await saying(), /^Problem 1 of 3: /);
  assert.deepEqual(await highlighted("Check"), [0]);
  // An input edit leaves the Check list alone too.
  await tab("Run");
  await button("JSON").click();
  await page.getByLabel("Input (JSON)").fill('{"x": "a"}');
  assert.deepEqual(await highlighted("Check"), [0]);

  // Build problems belong to their build (defect 1). F8 from one of them starts at the first Check problem.
  const build = async () => {
    await menu("Build");
    await button("Paste prompt").click();
    await status("Build · problems found");
    await tab("Lock");
    await row(2).waitFor();
    assert.equal(await page.locator("#panel .row").count(), 3);
  };
  const gone = async () => {
    await tab("Lock");
    await page.getByText("Project lock").waitFor();
    assert.equal(await page.locator("#panel .row").count(), 0);
    assert.equal(await page.getByText("Build refused").count(), 0);
    assert.equal(await saying(), "");
  };
  await build();
  await row(1).click();
  assert.equal(await chose(1, 3, "Lock"), 1);
  await shot("build");
  assert.deepEqual(await highlighted("Check"), [], "one selection for every list");
  await page.keyboard.press("F8");
  assert.equal(await chose(0, 3), 0);
  // A new Check ends a hold. The Build row is still selected, so it shows again, and is not said again.
  await tab("Lock");
  await row(1).click();
  await chose(1, 3, "Lock");
  before = await commits();
  await said();
  await page.keyboard.down("F8");
  await settled();
  assert.equal(await caret(), 0);
  assert.deepEqual(await highlighted("Lock"), [], "the held row shows instead");
  await check(3);
  assert.deepEqual(await highlighted("Lock"), [1]);
  await page.keyboard.up("F8");
  await settled();
  assert.deepEqual(await highlighted("Lock"), [1]);
  assert.equal(await commits(), before);
  assert.deepEqual([await saying(), await said()], ["", []]);
  await edit("bad\nbad\nbad\n");
  await gone();
  await shot("build-gone");
  // On desktop the edit's own Check opens its panel when it ends, so it goes before the build, however slow the machine.
  const checked = () => status("Check · problems found");
  await checked();
  await build();
  await row(0).click();
  await chose(0, 3, "Lock");
  await menu("Reset");
  await button("Reset this file").click();
  await gone();
  await edit("bad\nbad\nbad");
  await checked();
  await build();
  await row(0).click();
  await chose(0, 3, "Lock");
  await button("Gallery").click();
  await button("Discard changes").click();
  await page.locator(".demo-card").first().click();
  await page.locator(".cm-content").waitFor({ state: "attached" });
  await gone();
  await button("Gallery").click();
  await project();

  // Run and Preview rows. An input edit retires both.
  for (const [name, press] of [["Run", () => button("Run").click()], ["Preview", async () => {
    await tab("Preview");
    await button("Preview requests").click();
  }]]) {
    await tab("Run");
    await button("JSON").click();
    await page.getByLabel("Input (JSON)").fill('{"x": "a"}');
    await press();
    await status(name + " · problems found");
    await row(0).click();
    assert.equal(await chose(0, 1, name), 13);
    await shot(name.toLowerCase());
    await tab("Run");
    await page.getByLabel("Input (JSON)").fill('{"x": "b"}');
    assert.equal(await saying(), "");
    assert.deepEqual(await highlighted(name), []);
  }

  // Problems with no place are text: no button, no mark, not counted and skipped by F8 (defect 4).
  const place = (line, message) => ({ code: "VL0101", severity: "error", message, file: "double_then_add_one.velme",
    span: { start: line * 10, end: line * 10 + 1, line, column: 1 } });
  const none = { start: 0, end: 0, line: 1, column: 1 };
  await page.evaluate(patch => { window.patch = patch; }, [
    { ...place(1, "the lock"), file: "velme.lock", span: none }, place(3, "third\u202e\nline " + "x".repeat(300)),
    { ...place(1, "nowhere"), span: none }, { ...place(1, "no span"), span: undefined }, place(4, "fourth"),
    { ...place(2, "elsewhere"), file: "other.velme" }]);
  await check(6);
  assert.equal(await page.evaluate(() => window.patched), 1);
  assert.deepEqual(await page.locator("#panel .row").evaluateAll(rows => rows.map(row => row.tagName)),
    ["DIV", "BUTTON", "DIV", "DIV", "BUTTON", "DIV"]);
  const plain = await page.locator("#panel div.row").allInnerTexts();
  assert.deepEqual(plain.map(text => text.replace(/\s+/g, " ")),
    ["the lock", "nowhere", "no span", "elsewhere"].map(message => "VL0101 · error " + message));
  await shot("no-place");
  if (phone) await tab("Code");
  assert.equal(await page.locator(".cm-line .problem").count(), 2);
  assert.equal(await page.locator(".cm-gutterElement.issues, .issues .cm-gutterElement:has-text('!')").count(), 2);
  await said();
  await page.keyboard.press("F8");
  await problemStatus.filter({ hasText: "Problem 1 of 2: " }).waitFor();
  assert.equal(await caret(), 2, "the first problem with a place");
  assert.deepEqual(await highlighted(phone && "Check"), [1]);
  const [spoken] = await said();
  assert.match(spoken, /^Problem 1 of 2: third\\u202e line x+…$/);
  assert.equal(Array.from(spoken).length, "Problem 1 of 2: ".length + 200);
  const { height, lineHeight, right } = await problemStatus.evaluate(el => ({ height: el.getBoundingClientRect().height,
    lineHeight: parseFloat(getComputedStyle(el).lineHeight), right: el.getBoundingClientRect().right }));
  assert(height <= lineHeight * 1.2 && right <= width, "one visible line");
  await shot("long-message");
  await page.keyboard.press("F8");
  await problemStatus.filter({ hasText: "Problem 2 of 2: fourth" }).waitFor();
  assert.equal(await caret(), 3);
  assert.deepEqual(await highlighted(phone && "Check"), [4]);
  await page.evaluate(() => { delete window.patch; });

  // The row scrolls into view, and the editor keeps the focus.
  await edit(Array(60).fill("bad").join("\n"));
  await check(60);
  const inView = index => row(index).evaluate(el => {
    const box = el.getBoundingClientRect();
    const view = el.closest("#panel").getBoundingClientRect();
    return box.top >= view.top - 1 && box.bottom <= view.bottom + 1;
  });
  assert.equal(await inView(59), false);
  await page.keyboard.press("Shift+F8");
  await problemStatus.filter({ hasText: "Problem 60 of 60: " }).waitFor();
  assert(await editing());
  if (phone) await tab("Check");
  await settled();
  assert.equal(await inView(59), true);
  await shot("scrolled");
  if (!phone) {
    // Only a choice or a panel change scrolls. Other state changes leave the list where the reader put it.
    await page.locator("#panel").evaluate(el => { el.scrollTop = 0; });
    await page.getByLabel("Editor width").press("ArrowRight");
    await settled();
    assert.equal(await page.getByLabel("Editor width").inputValue(), "56");
    assert.equal(await page.locator("#panel").evaluate(el => el.scrollTop), 0);
  }

  if (phone) {
    // The status row takes its height when a hold or a click starts, so the line it reaches stays in view.
    const code = () => page.locator(".cm-scroller").evaluate(el => {
      const view = el.getBoundingClientRect();
      const { focusNode } = el.getRootNode().getSelection();
      const line = [...el.querySelectorAll(".cm-line")].find(line => line.contains(focusNode))?.getBoundingClientRect();
      return { height: view.height, visible: !!line && line.top >= view.top - 1 && line.bottom <= view.bottom + 1 };
    });
    for (const how of ["hold", "press", "click"]) {
      await check(60);
      await tab("Code");
      await page.locator(".cm-scroller").evaluate(el => { el.scrollTop = 0; });
      await settled();
      const idle = await code();
      assert.equal(idle.visible, false, how + " starts away from the line");
      if (how === "click") {
        await tab("Check");
        await row(59).click();
      } else {
        // A hold goes to the first problem and repeats back to the last. A press goes straight there.
        if (how === "hold") {
          await page.keyboard.down("F8");
          await settled();
        }
        await page.keyboard.down("Shift");
        await page.keyboard.down("F8");
        await settled();
        const held = await code();
        assert(held.visible && held.height < idle.height, how + " makes room at once");
        await page.keyboard.up("F8");
        await page.keyboard.up("Shift");
        await problemStatus.filter({ hasText: "Problem 60 of 60: " }).waitFor();
        await settled();
        assert.equal((await code()).height, held.height, how + " shifts nothing at key-up");
      }
      await problemStatus.filter({ hasText: "Problem 60 of 60: " }).waitFor();
      await settled();
      assert.equal((await code()).visible, true, how + " keeps line 60 in view");
      await shot("line-60-" + how);
    }
    // Paste consent hides Code on a phone, so F8 neither moves nor commits. Two naming warnings still let the build start.
    const warned = example.replace("Multiply", "Please multiply").replaceAll("doubled", "Doubled");
    await edit(warned + "\n" + warned.slice(warned.indexOf("goal Main")).replaceAll("Main", "Other"));
    await status("Check finished");
    await page.keyboard.press("F8");
    const first = await problemStatus.innerText();
    const count = Number(/^Problem 1 of (\d+): /.exec(first)[1]);
    assert(count > 1);
    before = await commits();
    await menu("Build");
    await button("Paste prompt").click();
    await page.getByLabel("Assistant reply").focus();
    for (const key of ["F8", "F8", "Shift+F8"]) await page.keyboard.press(key);
    await settled();
    assert.equal(await commits(), before);
    assert.equal(await page.locator("#code").isVisible(), false);
    assert.equal(await problemStatus.innerText(), first);
    assert(await page.getByLabel("Assistant reply").evaluate(el => el === document.activeElement));
    await shot("paste");
    await button("Cancel", page.getByRole("region", { name: "Paste build" })).click();
    await page.keyboard.press("F8");
    await status("Problem 2 of " + count);
    assert(await editing(), "F8 goes on after consent from where it was");
  }
  await context.close();
}

// AC-WEB-14. The row shows before its reply, and a late reply shows only a row that is still there.
async function record(width) {
  const { phone, context, page, shot, button, tab, status, menu, row, said, saying, settled, edit, caret, editing, check, highlighted, suspend,
    project } = await visit(width);
  const message = "The highlighted problem wasn't changed. The editor stays where it is.";
  const layoutMessage = "Layout wasn't changed. Your previous layout is still active.";
  const barrier = () => page.evaluate(() => window.velme.shell.layout.submit(55));
  const diagnostics = () => page.evaluate(() => window.velme.shell.selection.diagnostics);
  const stored = async () => JSON.parse((await diagnostics()).bytes).row;
  const steps = () => page.evaluate(() => window.lane.steps.filter(([demo]) => demo === "selection").map(([, value]) => value));
  const notices = () => page.evaluate(() => window.notices.splice(0));
  const region = () => page.evaluate(() => [...document.querySelector(".shell-notice").childNodes]
    .filter(node => node.nodeType === Node.TEXT_NODE).map(node => node.data).join(""));
  // On a phone the tab that shows the rows is its own step. Settle it first, so the next one posted is the row's.
  const hold = async mode => {
    if (phone) {
      await tab("Check");
      await barrier();
    }
    await page.evaluate(mode => { window.lane.hold = true; window.lane.mode = mode; }, mode);
  };
  const held = () => page.waitForFunction(() => !!window.lane.release);
  const deliver = async mode => {
    await held();
    await page.evaluate(mode => { window.lane.mode = mode; window.lane.hold = false; window.lane.release(); }, mode);
    await settled();
  };
  const pick = async index => {
    if (phone) await tab("Check");
    await row(index).click();
    await page.locator(".problem-status").filter({ hasText: `Problem ${index + 1} of ` }).waitFor();
  };
  const marked = () => highlighted(phone && "Check");
  const four = "bad\nbad\nbad\nbad";
  const fresh = async () => {
    await edit(four);
    await check(4);
  };

  // Before the reply the row, the editor and the status line have all moved, and one step is out.
  await fresh();
  await hold();
  await row(1).click();
  await held();
  assert.match(await saying(), /^Problem 2 of 4: /);
  assert.equal(await caret(), 1);
  assert(await editing(), "the focus never waits");
  assert.deepEqual([await stored(), (await steps()).length], ["", 1]);
  assert.deepEqual(await marked(), [1], "the highlight waits for its reply");
  await shot("held");
  await deliver();
  await barrier();
  const [second] = await steps();
  assert.match(second, /^s\d+$/);
  assert.deepEqual([await stored(), (await diagnostics()).generation], [second, "1"]);
  assert.deepEqual(await marked(), [1]);
  assert.equal((await said()).length, 1, "a commit says nothing again");
  // The stored row submits nothing, unless another row is still waiting.
  await pick(1);
  await barrier();
  assert.equal((await steps()).length, 1);
  await hold();
  await pick(0);
  await pick(1);
  await deliver();
  await barrier();
  const [, first, again] = await steps();
  assert.deepEqual([(await steps()).length, again, await stored()], [3, second, second]);
  assert.notEqual(first, second);
  assert.deepEqual(await marked(), [1]);

  // A held key posts one step, at key-up, for its last row.
  await page.keyboard.down("F8");
  await page.keyboard.down("F8");
  await settled();
  await barrier();
  assert.equal(await caret(), 3);
  assert.equal((await steps()).length, 3, "no step during the hold");
  await page.keyboard.up("F8");
  await barrier();
  assert.equal((await steps()).length, 4);
  assert.equal(await stored(), (await steps()).at(-1));
  assert.deepEqual(await marked(), [3]);

  // Each of these retires the row while its step is in flight. The step commits, except that a reset supersedes it.
  const warned = example.replace("Multiply", "Please multiply").replaceAll("doubled", "Doubled");
  const warnings = async () => {
    await edit(warned);
    await status("Check finished");
    if (phone) await tab("Check");
    await row(0).waitFor();
  };
  const build = async () => {
    await menu("Build");
    await button("Paste prompt").click();
    await page.getByLabel("Assistant reply").fill(JSON.stringify({ body: "return x * 2" }));
    await button("Verify reply").click();
    await button("Revert to previous lock").waitFor();
  };
  const leave = async () => {
    await button("Gallery").click();
    await button("Discard changes").click();
    await page.locator(".card").first().waitFor();
  };
  const retired = [["edit", fresh, async () => { await page.keyboard.insertText(" "); await status("Edited"); }],
    ["re-check", fresh, () => check(4)],
    ["verified build", warnings, build],
    ["lock revert", async () => { await tab("Check"); await page.keyboard.press("ControlOrMeta+Shift+Enter"); await row(0).waitFor(); },
      async () => { await tab("Lock"); await button("Revert to previous lock").click(); await status("Reverted to previous lock"); }],
    ["reset", fresh, async () => { await menu("Reset"); await button("Reset this file").click(); await page.locator(".cm-content").waitFor(); }],
    ["gallery", fresh, leave],
    ["open", async () => { await project(); await fresh(); }, async () => { await leave(); await project(); }]];
  for (const [name, prepare, retire] of retired) {
    await prepare();
    await barrier();
    const { generation } = await diagnostics();
    const before = (await steps()).length;
    await notices();
    await hold();
    await pick(0);
    await held();
    await retire();
    await settled();
    // The gallery has no editor, no list and no status line.
    const place = () => page.evaluate(() => [document.querySelectorAll("#panel [aria-current]").length, !!document.querySelector(".problem-status")?.textContent,
      document.activeElement.id || document.activeElement.className, document.querySelector("[role=tab][aria-selected=true]")?.id]);
    const caretOf = async () => await page.locator(".cm-content").count() ? caret() : undefined;
    const was = [await place(), await caretOf()];
    assert.deepEqual(was[0].slice(0, 2), [0, false], name + " shows no row");
    if (name === "edit" || name === "verified build") await shot("late-" + name.replace(" ", "-"));
    if (name === "reset") await page.evaluate(() => { window.lane.hold = false; window.lane.release?.(); });
    else await deliver();
    await settled();
    assert.deepEqual([await place(), await caretOf()], was, name + ": the late commit shows and moves nothing");
    await barrier();
    const after = await diagnostics();
    assert.deepEqual([after.failures, await notices(), (await steps()).length], [0, [], before + 1], name);
    assert.equal(after.generation, String(+generation + Number(name !== "reset")), name + " commits its step");
    if (name === "reset") assert.notEqual(await stored(), (await steps()).at(-1), "a reset keeps the committed row");
    else assert.equal(await stored(), (await steps()).at(-1), name);
  }

  // A refused latest row returns to the previous one with one notice. The editor and its focus stay, and F8 goes on from there.
  await fresh();
  await pick(0);
  await barrier();
  await said();
  await hold("refuse");
  await pick(1);
  await deliver();
  assert.deepEqual([await notices(), await caret(), await editing(), await saying()], [[message], 1, true, ""]);
  if (phone) await shot("returned-code");
  assert.deepEqual(await marked(), [0]);
  await shot("returned");
  assert.equal((await diagnostics()).failures, 1);
  assert.equal((await said()).length, 1, "the returned row is not said again");
  await page.keyboard.press("F8");
  await barrier();
  assert.equal(await caret(), 2, "F8 goes on from the row the editor reached");
  assert.deepEqual(await marked(), [2]);
  await page.waitForFunction(() => !document.querySelector(".shell-notice").textContent.includes("wasn't"));
  assert.equal((await diagnostics()).failures, 0);

  // An older failure never moves a newer row, whether that one is waiting or still held.
  await hold("refuse");
  await pick(0);
  await pick(1);
  await deliver();
  await barrier();
  assert.deepEqual([await notices(), await marked()], [[], [1]]);
  await hold("refuse");
  await pick(3);
  await page.keyboard.down("F8");
  await deliver();
  assert.equal(await caret(), 0);
  assert.deepEqual(await notices(), []);
  await page.keyboard.up("F8");
  await barrier();
  assert.deepEqual([await marked(), await notices(), await stored()], [[0], [], (await steps()).at(-1)]);

  // A row that is gone says nothing about its failure, but a real fault still counts.
  await hold("worker");
  await pick(2);
  await page.locator(".cm-content").click();
  await page.keyboard.insertText(" ");
  await status("Edited");
  await deliver();
  assert.deepEqual([await notices(), (await diagnostics()).failures], [[], 1]);
  assert.equal(await saying(), "");

  // A fault that stops another record's step supersedes the waiting row, and one notice names both.
  await fresh();
  await pick(0);
  await barrier();
  await notices();
  await hold("worker");
  await page.evaluate(() => { void window.velme.shell.layout.submit(55); });
  await pick(1);
  await deliver();
  assert.equal((await notices()).at(-1), layoutMessage + " " + message);
  assert.deepEqual([await caret(), await editing(), (await diagnostics()).failures], [1, true, 0]);
  assert.deepEqual(await marked(), [0]);
  await shot("both-failed");

  // Suspending the page abandons the row silently.
  await barrier();
  await notices();
  await hold();
  await pick(2);
  await held();
  await suspend();
  await page.evaluate(() => { window.lane.hold = false; window.lane.release?.(); });
  await settled();
  assert.deepEqual([await notices(), await saying(), await marked()], [[], "", [0]]);

  // The tenth row finds the queue full and returns to the newest one still waiting. No older commit moves the highlight.
  await barrier();
  await page.keyboard.press("F8");
  await barrier();
  const count = (await steps()).length;
  const from = await caret();
  await said();
  await hold();
  for (let i = 0; i < 9; i++) await page.keyboard.press("F8");
  await held();
  assert.deepEqual(await notices(), []);
  await page.keyboard.press("F8");
  await page.waitForFunction(() => window.notices.length === 1);
  assert.deepEqual([await notices(), await caret(), await editing(), await saying()], [[message], (from + 10) % 4, true, ""]);
  if (!phone) {
    assert.deepEqual(await highlighted(), [(from + 9) % 4]);
    await page.evaluate(() => {
      window.moves = [];
      new MutationObserver(() => window.moves.push(document.querySelectorAll("#panel [aria-current]").length))
        .observe(document.querySelector("#panel"), { subtree: true, attributeFilter: ["aria-current"] });
    });
  }
  await shot("overflow");
  await deliver();
  await barrier();
  assert.equal((await steps()).length, count + 9, "the refused row posts no step");
  assert.equal(await region(), message, "older commits leave the notice of the latest action");
  if (!phone) assert.deepEqual(await page.evaluate(() => window.moves), []);
  assert.deepEqual(await marked(), [(from + 9) % 4]);
  assert.equal(await stored(), (await steps()).at(-1));

  // Three failures in a row. F8 advances through each one, and only a new action then takes the announced path.
  await pick(0);
  await barrier();
  await notices();
  for (const [i, mode] of ["refuse", "worker", "timeout"].entries()) {
    // Another record restarts the Worker, and its commit leaves this record's streak alone.
    assert.equal(await barrier(), "committed");
    await page.evaluate(mode => { window.lane.mode = mode; }, mode);
    await page.keyboard.press("F8");
    await page.waitForFunction(n => window.velme.shell.selection.diagnostics.failures === n, i + 1);
    await page.waitForFunction(() => window.notices.length === 1);
    assert.deepEqual([await notices(), await caret(), await editing()], [[message], i + 1, true], mode);
    assert.deepEqual(await marked(), [0], mode);
  }
  assert.equal((await diagnostics()).disabled, true);
  const posted = (await steps()).length;
  assert.equal(await page.getByText(/built-in/).count(), 0);
  // The committed row again posts nothing, and the old failure no longer describes the screen.
  assert.equal(await region(), message);
  await page.keyboard.press("F8");
  await settled();
  assert.deepEqual([await caret(), await notices(), await region()], [0, [], ""]);
  await page.keyboard.press("F8");
  await page.waitForFunction(() => window.notices.length === 1);
  assert.deepEqual([await notices(), await caret()], [["Using built-in problem highlighting until reload."], 1]);
  assert.deepEqual(await marked(), [1]);
  await shot("fallback");
  assert.deepEqual([(await steps()).length, (await diagnostics()).failures], [posted, 3], "the built-in path posts no step");
  assert.equal(await barrier(), "committed", "the other records stay on Velme");
  await menu("Reset");
  await button("Reset this file").click();
  assert.equal((await diagnostics()).disabled, true, "a reset keeps the built-in path");
  await context.close();
}

async function lockProblem() {
  const page = await browser.newPage();
  page.setDefaultTimeout(6000);
  const link = JSON.stringify({ release: site.manifest.release_id, id: base.source, source: example, lock: "garbage" });
  await page.addInitScript(observe);
  await page.goto(site.origin + "/#project=" + deflateRawSync(link).toString("base64url"));
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+Shift+Enter");
  await page.locator("#panel div.row", { hasText: "VL0901" }).waitFor();
  assert.equal(await page.locator("#panel button.row").count(), 0);
  assert.equal(await page.locator(".cm-line .problem").count(), 0);
  await page.keyboard.press("F8");
  assert.equal(await page.evaluate(() => window.commits.length), 0);
  await page.close();
}

// Review of P14c: text put over the same text cleared the marks and started no Check, which would bring them back.
async function sameText() {
  const page = await browser.newPage();
  page.setDefaultTimeout(6000);
  await page.goto(site.origin + "/#gallery=" + encodeURIComponent(base.source));
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("bad\nbad");
  const marks = page.locator(".cm-line .problem");
  const marked = async () => {
    await marks.nth(1).waitFor();
    assert.equal(await page.locator(".issues .cm-gutterElement:has-text('!')").count(), 2);
    assert.equal(await page.locator("#panel .row").count(), 2);
  };
  await marked();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("bad\nbad");
  assert.equal(await marks.count(), 0, "an edit takes the marks away until its Check");
  await marked();
  await page.close();
}

async function dialogProblems() {
  const page = await browser.newPage();
  page.setDefaultTimeout(6000);
  const outside = [];
  await page.route("**/*", route => {
    if (new URL(route.request().url()).origin === site.origin) return route.continue();
    outside.push(route.request().url());
    return route.abort();
  });
  await page.goto(site.origin + "/#gallery=" + encodeURIComponent(base.source));
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("bad\nbad");
  await page.getByRole("button", { name: "Build", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("API key").fill("fixture");
  await dialog.getByRole("button", { name: "Use key", exact: true }).click();
  await dialog.getByText("Build refused").waitFor();
  assert.deepEqual(await dialog.locator(".error-text").allInnerTexts(), Array(2).fill("VL0101 · " + line));
  if (captures) await page.screenshot({ path: join(captures, "selection-dialog.png") });
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await page.locator(".cm-content").click();
  await page.keyboard.insertText(" ");
  await page.getByRole("tab", { name: "Lock", exact: true }).click();
  await page.getByText("Project lock").waitFor();
  assert.equal(await page.getByText("Build refused").count(), 0);
  assert.deepEqual(outside, []);
  await page.close();
}

try {
  countCommits();
  for (const width of [1440, 390]) await selection(width);
  for (const width of [1440, 390]) await record(width);
  await lockProblem();
  await sameText();
  await dialogProblems();
  assert.deepEqual(errors, []);
} catch (error) {
  console.error(errors.slice(0, 3), error);
  process.exitCode = 1;
} finally {
  await browser.close();
  site.server.close();
  clearTimeout(watchdog);
}
