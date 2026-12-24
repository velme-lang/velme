// Shares that run and app links (R-WEB-14, R-WEB-18, AC-WEB-18) in the shipped site, at 1440 and 390 px.
import assert from "node:assert/strict";
import { join } from "node:path";
import { crc32, deflateRawSync, inflateRawSync } from "node:zlib";
import { chromium } from "playwright-core";
import { serve } from "./pages.mjs";

const watchdog = setTimeout(() => { console.error("share deadline"); process.exit(1); }, 90_000);
const site = await serve(process.argv[2]);
const browser = await chromium.launch();
const errors = [];
const captures = process.env.VELME_CAPTURE;
const release = site.manifest.release_id;
const beginner = site.manifest.gallery.find(card => card.source.endsWith("double_then_add_one.velme"));

const gallery = "#gallery=" + encodeURIComponent(beginner.source);

// The two link forms, written here apart from the page's own code.
const pack = (project, app = false) => {
  const deflated = deflateRawSync(JSON.stringify(project));
  if (!app) return "#project=" + deflated.toString("base64url");
  const sum = Buffer.alloc(4);
  sum.writeUInt32LE(crc32(deflated));
  return "#app=" + Buffer.concat([deflated, sum]).toString("base64url");
};
const unpack = hash => {
  assert.match(hash, /^#(app|project)=/, "a whole link");
  const app = hash.startsWith("#app=");
  const bytes = Buffer.from(hash.slice(app ? 5 : 9), "base64url");
  return JSON.parse(inflateRawSync(app ? bytes.subarray(0, -4) : bytes));
};

// Every operation the page sends a Worker. A Check waits while `holdChecks` is set.
function observe() {
  window.ops = [];
  window.violations = [];
  addEventListener("securitypolicyviolation", e => window.violations.push(e.violatedDirective));
  const Worker = window.Worker;
  window.Worker = class extends Worker {
    postMessage(data, transfers) {
      if (data.op) window.ops.push(data.op);
      if (data.op === "check" && window.holdChecks) window.releaseCheck = () => super.postMessage(data, transfers);
      else super.postMessage(data, transfers);
    }
  };
}

// A page of its own context, so no key, storage or project of another one reaches it.
async function visit(hash = "", width = 1440) {
  const context = await browser.newContext({ viewport: { width, height: width === 390 ? 844 : 900 },
    permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  page.on("pageerror", e => errors.push(String(e)));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  await page.addInitScript(observe);
  await page.addInitScript({ path: "tests/browser/node_modules/axe-core/axe.min.js" });
  await page.goto(site.origin + "/" + hash);
  if (hash) await page.locator(".cm-content").waitFor({ state: "attached" });
  return page;
}

const button = (page, name) => page.getByRole("button", { name, exact: true });
const tab = (page, name) => page.getByRole("tab", { name, exact: true });
const dialog = page => page.locator("dialog[open]");
const count = (page, ...ops) => page.evaluate(ops => window.ops.filter(op => ops.includes(op)).length, ops);
const phone = page => page.viewportSize().width === 390;

async function press(page, name) {
  if (phone(page)) await page.getByRole("button", { name: "More" }).click();
  await button(phone(page) ? dialog(page) : page.locator("header"), name).click();
}

async function check(page) {
  await press(page, "Check");
  await page.getByRole("status").filter({ hasText: /^Check (finished|· problems found)/ }).waitFor();
}

async function run(page, expected) {
  await button(page, "Run").click();
  await page.locator("#output").waitFor();
  assert.equal(await page.locator("#output").innerText(), expected);
}

async function clean(page, label) {
  const violations = await page.evaluate(async () => (await window.axe.run(document, { runOnly: { type: "tag",
    values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] } })).violations.map(v =>
    [v.id, v.nodes.map(n => [n.target, n.failureSummary])]));
  assert.deepEqual(violations, [], label);
  assert.deepEqual(await page.evaluate(() => window.violations), [], label + " CSP");
  assert.deepEqual(errors, [], label);
}

// The open dialog's links. Each has its own copy button and a refused app link neither field nor button.
async function offers(page, reason) {
  const box = dialog(page);
  if (reason) await box.getByText("No app link. " + reason, { exact: true }).waitFor();
  else await box.getByLabel("App link").waitFor();
  assert.equal(await button(box, "Copy app link").count(), reason ? 0 : 1);
  assert.equal(await box.getByLabel("App link").count(), reason ? 0 : 1);
  assert.equal(await box.getByText(/^No app link/).count(), reason ? 1 : 0);
  assert.equal(await box.getByRole("button", { name: /^(Check|Cancel check)$/ }).count(), reason === unchecked ? 1 : 0, "a Check button beside that reason only");
  await box.getByText("The link puts your program and the input values you entered in browser history and anywhere you paste it.",
    { exact: true }).waitFor();
  assert.equal(await box.getByText("This link may stop running after a Velme update.", { exact: true }).count(), reason ? 0 : 1);
  const hash = async label => new URL(await box.getByLabel(label).inputValue()).hash;
  return { link: await hash("Project link"), app: reason ? undefined : await hash("App link") };
}

const unchecked = "Check this project first.";
// Opening the dialog starts no operation, whatever it says.
async function share(page, reason, name) {
  const before = await page.evaluate(() => window.ops.length);
  await press(page, "Share");
  const links = await offers(page, reason);
  if (!phone(page)) assert.equal(await page.evaluate(() => document.activeElement.value?.includes("/#")), true, "focus starts on the link");
  assert.equal(await page.evaluate(() => window.ops.length), before, "sharing starts nothing");
  if (name) {
    const label = `share-${page.viewportSize().width}-${name}`;
    if (captures) await page.screenshot({ path: join(captures, label + ".png") });
    assert.deepEqual(await page.evaluate(() => {
      const box = document.querySelector("dialog[open]");
      return [document.documentElement.scrollWidth <= innerWidth, box.scrollWidth <= box.clientWidth];
    }), [true, true], label + " overflows");
    await clean(page, label);
  }
  return links;
}
const close = page => button(dialog(page), "Close").click();

async function replaceSource(page, source) {
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(source);
}

const source = `language: velme/0.4

goal Main(x: Number) -> Number:
    plan: "Multiply x by 2."
    check:
        - result == x * 2
`;

// What the Lock panel says of a goal that a run used.
async function locked(page, goal, said) {
  await tab(page, "Lock").click();
  await page.locator("summary").filter({ hasText: goal + " · locked" }).click();
  assert.match(await page.locator("details[open]").innerText(), said);
}
const claimed = /Built version b3:[0-9a-f]{64}\nNot tested in this browser\.$/;
const verified = /Verified artifact b3:[0-9a-f]{64}$/;

// A project built here runs from its links in pages that never had a key, and its offer follows its check.
async function built() {
  const page = await visit();
  await button(page, "Start empty").click();
  await replaceSource(page, source);
  await page.getByText("No problems").waitFor();
  await share(page, "Build Main first.", "refused");
  await close(page);

  await button(page, "Build").click();
  await button(dialog(page), "Paste prompt").click();
  await page.getByLabel("Assistant reply").fill('{"body":"return x * 2"}');
  await button(page, "Verify reply").click();
  await page.getByText(/Main · locked/).waitFor();
  // The build dropped the check, whose lock it replaced.
  await share(page, unchecked);
  await close(page);
  await check(page);
  await tab(page, "Run").click();
  await button(page, "JSON").click();
  await page.getByLabel("Input (JSON)").fill('{"x": 9007199254740993}');
  await run(page, "Main(9007199254740993) = 18014398509481986");
  const { link, app } = await share(page, "", "offered");
  if (captures) console.log("one-goal built project: link", site.origin.length + 1 + link.length, "app link", site.origin.length + 1 + app.length);
  for (const [name, hash] of [["Copy link", link], ["Copy app link", app]]) {
    await button(dialog(page), name).click();
    await button(dialog(page), "Copied").waitFor();
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), site.origin + "/" + hash);
    await close(page);
    await share(page, "");
  }
  await close(page);

  const sent = unpack(link);
  assert.deepEqual(Object.keys(sent), ["release", "id", "source", "lock", "input", "goal", "artifacts"]);
  assert.equal(sent.artifacts.length, 1);
  assert.equal(sent.goal, "Main");
  assert.deepEqual(unpack(app), sent);
  await Promise.all([link, app].map(async hash => {
    const fresh = await visit(hash);
    // An edit's own Check would have come by now.
    await fresh.waitForTimeout(1200);
    assert.equal(await count(fresh, "check", "accept"), 0, "an opened link checks and runs nothing");
    assert.equal(await fresh.evaluate(() => window.velme.hasKey), false);
    await run(fresh, "Main(9007199254740993) = 18014398509481986");
    // Its hashes only prove that its files belong together, until a build here tests the goal again.
    await locked(fresh, "Main", claimed);
    if (captures && hash === app) await fresh.screenshot({ path: join(captures, "lock-1440-opened-link.png") });
    assert.doesNotMatch(await fresh.locator(".shell").innerText(), /\bverified (?!lock)|gallery original/i);
    await button(fresh, "Build").click();
    await button(dialog(fresh), "Paste prompt").click();
    await fresh.getByText("Build finished").first().waitFor();
    await locked(fresh, "Main", verified);
    // Another project starts over, even with the same files.
    await fresh.evaluate(hash => { location.hash = hash; }, hash === app ? link : app);
    await fresh.locator("#tab-Check[aria-selected=true]").waitFor();
    await run(fresh, "Main(9007199254740993) = 18014398509481986");
    await locked(fresh, "Main", claimed);
    await fresh.context().close();
  }));

  await rebuilt(app);

  // The offer and its link follow the project while the dialog is open.
  await page.evaluate(() => { window.holdChecks = true; });
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.insertText("# later\n");
  await page.waitForFunction(() => window.releaseCheck);
  await share(page, unchecked);
  await page.evaluate(() => { window.holdChecks = false; window.releaseCheck(); });
  const later = await offers(page);
  assert.equal(unpack(later.app).source, source + "# later\n");
  await close(page);

  // The lock that comes back has no build of this goal, and the check of the other lock says nothing about it.
  await tab(page, "Lock").click();
  await button(page, "Revert to previous lock").click();
  await share(page, unchecked);
  await close(page);
  await check(page);
  const { link: reverted } = await share(page, "Build Main first.");
  assert.deepEqual(unpack(reverted).artifacts, []);
  await close(page);
  await clean(page, "built");
  await page.context().close();

  await Promise.all([older(sent), refused(sent, app), unlisted(sent)]);
}

async function paste(page, reply) {
  await button(page, "Build").click();
  await button(dialog(page), "Paste prompt").click();
  await page.getByLabel("Assistant reply").fill(JSON.stringify({ body: reply }));
  await button(page, "Verify reply").click();
  await page.getByText("Build finished").first().waitFor();
}

// What a build here verified stays verified across an edit that keeps its lock, and says nothing of the link's own build.
async function rebuilt(app) {
  const page = await visit(app);
  const output = "Main(9007199254740993) = 18014398509481986";
  const append = async text => {
    await page.locator(".cm-content").click();
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.insertText(text);
  };
  await replaceSource(page, source.replace("Multiply x by 2.", "Add x to itself."));
  await paste(page, "return x + x");
  await append("# comment\n");
  await run(page, output);
  await locked(page, "Main", verified);
  await button(page, "Revert to previous lock").click();
  await button(page, "Reset").click();
  await button(dialog(page), "Reset this file").click();
  await run(page, output);
  await locked(page, "Main", claimed);
  await page.context().close();
}

// The open dialog never keeps the links of an earlier project.
async function refreshed() {
  const page = await visit(gallery);
  await check(page);
  await tab(page, "Run").click();
  await button(page, "JSON").click();
  await share(page, "");
  // Nothing behind the dialog can be typed into, so the input changes as a build's lock does, without a gesture.
  const set = value => page.locator("#panel .run-input").evaluate((node, value) => {
    node.value = value;
    node.dispatchEvent(new Event("input", { bubbles: true }));
  }, value);
  const field = dialog(page).getByLabel("Project link");
  await set('{"x": 5}');
  await page.waitForFunction(() => document.querySelector("dialog[open] input")?.value.includes("#project="));
  assert.equal(unpack(new URL(await field.inputValue()).hash).input, '{"x": 5}');
  await set('"'.repeat(4_300_000));
  await page.getByText("Reduce the project to 4 MiB before sharing or downloading.").waitFor();
  assert.equal(await field.count(), 0, "no link of the earlier project is left");
  assert.equal(await dialog(page).count(), 0, "the reason isn't behind the dialog");
  await page.context().close();
}

// An older link has no artifacts. A gallery project keeps the pinned ones (see `edited`), and a check of another one
// reports them missing.
async function older(sent) {
  const page = await visit(pack({ ...sent, artifacts: undefined, goal: undefined }));
  await check(page);
  await page.locator("#panel .row").filter({ hasText: "VL0701" }).first().waitFor();
  await share(page, "The check found problems.");
  await page.context().close();
}

async function refused(sent, app) {
  const [[key, text]] = sent.artifacts;
  const value = app.slice(5);
  const change = at => "#app=" + value.slice(0, at) + (value[at] === "A" ? "B" : "A") + value.slice(at + 1);
  const page = await visit();
  for (const [label, hash] of [
    ["malformed", pack({ ...sent, artifacts: [[key]] })],
    ["repeated", pack({ ...sent, artifacts: [[key, text], [key, text]] })],
    ["oversized", pack({ ...sent, artifacts: [[key, "x".repeat(17 * 65536 + 1)]] })],
    ["malformed in an app link", pack({ ...sent, artifacts: {} }, true)],
    ["no artifacts in an app link", pack({ ...sent, artifacts: undefined }, true)],
    ["no goal in an app link", pack({ ...sent, goal: undefined }, true)],
    ["an id with an empty part", pack({ ...sent, id: "examples//untitled.velme" })],
    ["an id with a .. part", pack({ ...sent, id: "examples/../untitled.velme" }, true)],
    ["changed app link", change(value.length >> 1)],
    ["changed checksum", change(value.length - 3)],
    ["cut app link", app.slice(0, -4)],
    ["no checksum in an app link", "#app=" + pack(sent).slice(9)],
  ]) {
    await page.goto(site.origin + "/");
    await button(page, "Start empty").waitFor();
    await page.evaluate(hash => { location.hash = hash; }, hash);
    await page.getByText("Invalid project link.").waitFor().catch(() => assert.fail(label + " opened"));
    assert.equal(await page.locator(".cm-content").count(), 0, label);
  }
  await page.context().close();
  // Its key no longer names its bytes, which only the Worker can tell.
  const changed = await visit(pack({ ...sent, artifacts: [[key, text.replace("{", "{ ")]] }));
  await check(changed);
  await changed.locator("#panel .row").filter({ hasText: "VL0703" }).first().waitFor();
  await share(changed, "The check found problems.");
  await changed.context().close();
}

// A link, an app link and an import of a project this release's gallery doesn't have open from their own files, which are
// also what Reset returns to, and are shared again whole.
async function unlisted(sent) {
  const id = "examples/gone/untitled.velme";
  const { stored } = await import("../../playground/project.ts");
  const files = { "untitled.velme": sent.source, "velme.lock": sent.lock, "input.json": sent.input,
    "playground.json": JSON.stringify({ release: "a".repeat(64), id }), [`.velme/artifacts/b3-${sent.artifacts[0][0].slice(3)}.json`]: sent.artifacts[0][1] };
  const zip = Buffer.from(stored(Object.entries(files).map(([name, text]) => ["untitled/" + name, Buffer.from(text)])));
  await Promise.all([pack({ ...sent, id }), pack({ ...sent, id }, true), undefined].map(async hash => {
    const page = await visit(hash);
    if (!hash) {
      await page.locator("input[type=file]").setInputFiles({ name: "x.zip", mimeType: "application/zip", buffer: zip });
      await page.getByText("Shared from " + "a".repeat(64)).waitFor();
    }
    await run(page, "Main(9007199254740993) = 18014398509481986");
    await locked(page, "Main", claimed);
    const { link } = await share(page, "");
    assert.deepEqual(unpack(link), { ...sent, id });
    await close(page);
    await replaceSource(page, "goal");
    await button(page, "Reset").click();
    await button(dialog(page), "Reset project to how it was opened").click();
    await run(page, "Main(9007199254740993) = 18014398509481986");
    assert.deepEqual(unpack((await share(page, "")).link), { ...sent, id });
    await page.context().close();
  }));
}

// A gallery project: its plain link names it, its app link carries it, and an edit makes both carry it.
async function edited(width) {
  const page = await visit(gallery, width);
  await share(page, unchecked, "unchecked");
  await button(dialog(page), "Check").click();
  await offers(page);
  // The Check button had the focus and is gone.
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Copy app link");
  await close(page);
  const { link, app } = await share(page, "", "gallery");
  assert.equal(link, gallery);
  const whole = unpack(app);
  assert.equal(whole.goal, "Main");
  const held = Object.keys(beginner.sha256).map(path => /b3-(\w{64})\.json$/.exec(path)?.[1]).filter(Boolean).sort();
  assert.equal(held.length, 3);
  assert.deepEqual(whole.artifacts.map(([key]) => key), held.map(hex => "b3:" + hex));
  await close(page);
  if (width === 390) {
    await page.context().close();
    return;
  }
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.insertText("\n# edited\n");
  await page.getByText("No problems").waitFor();
  const { link: changed } = await share(page, "");
  const sent = unpack(changed);
  assert(sent.source.endsWith("# edited\n"));
  assert.deepEqual(sent.artifacts, whole.artifacts);
  // An app link names its goal, another one than the gallery's here. The older form of the same project still runs.
  const { artifacts, goal, ...old } = sent;
  await Promise.all([[changed, "Main(4) = 9"], [pack(old), "Main(4) = 9"],
    [pack({ ...sent, goal: "Double" }, true), "Double(4) = 8"]].map(async ([hash, output]) => {
    const fresh = await visit(hash);
    await run(fresh, output);
    await fresh.context().close();
  }));
  // The gallery's own files with another run goal: only a whole link keeps the goal.
  const other = await visit(pack({ ...whole, goal: "Double" }, true));
  await check(other);
  const again = await share(other, "");
  assert.deepEqual([unpack(again.link), unpack(again.app)], [{ ...whole, goal: "Double" }, { ...whole, goal: "Double" }]);
  const download = other.waitForEvent("download");
  await button(dialog(other), "Download project (.zip)").click();
  const imported = await visit();
  await imported.locator("input[type=file]").setInputFiles(await (await download).path());
  await imported.locator(".cm-content").waitFor();
  await run(imported, "Double(4) = 8");
  await imported.context().close();
  await close(other);
  await button(other, "Reset").click();
  await button(dialog(other), "Reset project to the gallery original").waitFor();
  await other.context().close();
  await page.context().close();
}

// A link that names a live preview's project never starts it, unlike the gallery's own card.
async function preview() {
  const { demos: [demo] } = JSON.parse(site.files.get(`/releases/${release}/state-table-${site.manifest.sha256["state-table.json"]}.json`));
  const id = "examples/playground/" + demo.file;
  const project = { release, id, source, lock: "", input: "{}", goal: "Main", artifacts: [] };
  await Promise.all([pack(project), pack(project, true), "#gallery=" + encodeURIComponent(id)].map(async hash => {
    const page = await visit(hash);
    const own = hash.startsWith("#gallery=");
    if (own) await page.locator(".demo-status").waitFor();
    else await page.waitForTimeout(1200);
    assert.equal(await tab(page, "Preview").getAttribute("aria-selected"), String(own));
    await tab(page, "Preview").click();
    assert.equal(await page.locator(".demo").count(), own ? 1 : 0);
    await page.context().close();
  }));
}

// Each other reason. A goal the source lacks opens the project as any missing goal does.
async function reasons() {
  const project = { release, id: "untitled.velme", source, lock: 'version = 1\nlanguage = "0.4"\n', input: "{}", artifacts: [] };
  const random = source.replace("    plan", "    effects random\n    plan");
  await Promise.all([
    [{ ...project, source: random }, "Main, or a goal it calls, has effects."],
    [{ ...project, source: random + "\ngoal Other(x: Number) -> Number:\n    call:\n        result = Mai(x)\n" }, "The check found problems."],
    [{ ...project, goal: "No\u202eGoal" }, "This program has no goal No\\u202eGoal."],
  ].map(async ([given, reason]) => {
    const page = await visit(pack(given, !!given.goal));
    await share(page, unchecked);
    await close(page);
    await check(page);
    await share(page, reason);
    await page.context().close();
  }));
}

try {
  await Promise.all([built(), edited(1440), edited(390), reasons(), preview(), refreshed()]);
  assert.deepEqual(errors, []);
} finally {
  clearTimeout(watchdog);
  await browser.close();
  await site.close?.();
}
console.log("share checks passed");
process.exit(0);
