// What share.mjs and app.mjs share: the shipped site in one browser, links packed by hand, and the page's controls.
import assert from "node:assert/strict";
import { crc32, deflateRawSync, inflateRawSync } from "node:zlib";
import { chromium } from "playwright-core";
import { serve } from "./pages.mjs";

export const site = await serve(process.argv[2]);
export const browser = await chromium.launch();
export const errors = [];

// The two link forms, written here apart from the page's own code.
export const pack = (project, app = false) => {
  const deflated = deflateRawSync(JSON.stringify(project));
  if (!app) return "#project=" + deflated.toString("base64url");
  const sum = Buffer.alloc(4);
  sum.writeUInt32LE(crc32(deflated));
  return "#app=" + Buffer.concat([deflated, sum]).toString("base64url");
};
export const unpack = hash => {
  assert.match(hash, /^#(app|project)=/, "a whole link");
  const app = hash.startsWith("#app=");
  const bytes = Buffer.from(hash.slice(app ? 5 : 9), "base64url");
  return JSON.parse(inflateRawSync(app ? bytes.subarray(0, -4) : bytes));
};

// Every operation the page sends a Worker. A Check waits while `holdChecks` is set, and a Run while `holdRuns` is; the
// next Check's transfer fails once after `failCheck`, and the next admission's after `failInspect`. `holdInspect` never
// sends the next admission, and `spoilInspect` sends it that many zero bytes, so the Worker itself answers `answered`.
export function observe() {
  window.ops = [];
  window.violations = [];
  addEventListener("securitypolicyviolation", e => window.violations.push(e.violatedDirective));
  // The text the page copies, byte for byte: Windows gives a clipboard text back with its own line ends.
  const { clipboard } = navigator;
  const write = clipboard.writeText.bind(clipboard);
  clipboard.writeText = async text => {
    await write(text);
    window.copied = text;
  };
  const Worker = window.Worker;
  window.Worker = class extends Worker {
    postMessage(data, transfers) {
      if (data.op) window.ops.push(data.op);
      if (data.op === "check" && window.failCheck) {
        window.failCheck = false;
        throw Error("lost");
      }
      if (data.op === "inspect") {
        if (window.failInspect) {
          window.failInspect = false;
          throw Error("lost");
        }
        if (window.holdInspect) return void (window.holdInspect = false);
        if (window.spoilInspect) {
          const frame = new Uint8Array(window.spoilInspect);
          window.spoilInspect = 0;
          this.addEventListener("message", ({ data }) => window.answered = data.error ?? data.report, { once: true });
          return super.postMessage({ ...data, frame }, [frame.buffer]);
        }
      }
      if (data.op === "check" && window.holdChecks) window.releaseCheck = () => super.postMessage(data, transfers);
      else if (data.op === "accept" && window.holdRuns) window.releaseRun = () => super.postMessage(data, transfers);
      else super.postMessage(data, transfers);
    }
  };
}

// An app link's "See how it works": the workspace, with its editor.
export async function seeHow(page) {
  await button(page, "See how it works").click();
  await page.locator(".cm-content").waitFor({ state: "attached" });
}

// A page of its own context, so no key, storage or project of another one reaches it.
export async function visit(hash = "", width = 1440) {
  const context = await browser.newContext({ viewport: { width, height: width === 390 ? 844 : 900 },
    permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  page.on("pageerror", e => errors.push(String(e)));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  const lost = [];
  page.on("requestfailed", request => lost.push(new URL(request.url()).pathname + " " + request.failure()?.errorText));
  await page.addInitScript(observe);
  await page.addInitScript({ path: "tests/browser/node_modules/axe-core/axe.min.js" });
  await page.goto(site.origin + "/" + hash);
  if (hash) await page.locator(hash.startsWith("#app=") ? ".app" : ".cm-content").first().waitFor({ state: "attached" }).catch(async error => {
    // Say what the page shows instead, so a slow machine, a lost request and a page that never opens can be told apart.
    const ops = await page.evaluate(() => window.ops).catch(String);
    const text = await page.locator("body").innerText({ timeout: 1000 }).catch(String);
    error.message += "\n" + JSON.stringify({ lost, errors, ops, text: text.slice(0, 400) });
    throw error;
  });
  return page;
}

// Runs the cases a few at a time: a small CI machine that loads every page at once leaves one waiting past its timeout.
export async function pool(size, cases) {
  const left = [...cases];
  await Promise.all(Array.from({ length: size }, async () => {
    while (left.length) await left.shift()();
  }));
}

export const button = (page, name) => page.getByRole("button", { name, exact: true });
export const tab = (page, name) => page.getByRole("tab", { name, exact: true });
export const dialog = page => page.locator("dialog[open]");
export const count = (page, ...ops) => page.evaluate(ops => window.ops.filter(op => ops.includes(op)).length, ops);
// The operations started so far. A Worker's own start (`init`, `attach_port`) and the shell's records (`step`) aren't
// any, and on a slow machine they are still sent when the page can already be used.
export const started = page => page.evaluate(() =>
  window.ops.filter(op => !["init", "attach_port", "step"].includes(op)).length);
export const phone = page => page.viewportSize().width === 390;

export async function press(page, name) {
  if (phone(page)) await page.getByRole("button", { name: "More" }).click();
  await button(phone(page) ? dialog(page) : page.locator("header"), name).click();
}

export async function check(page) {
  await press(page, "Check");
  await page.getByRole("status").filter({ hasText: /^Check (finished|· problems found)/ }).waitFor();
}

export async function run(page, expected) {
  await button(page, "Run").click();
  await page.locator("#output").waitFor();
  assert.equal(await page.locator("#output").innerText(), expected);
}

export async function clean(page, label) {
  const violations = await page.evaluate(async () => {
    const scan = () => window.axe.run(document, { runOnly: { type: "tag",
      values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] } });
    // axe throws when the page changes under its scan, as when a check ends. What it finds is never tried again.
    return (await scan().catch(scan)).violations.map(v => [v.id, v.nodes.map(n => [n.target, n.failureSummary])]);
  });
  assert.deepEqual(violations, [], label);
  assert.deepEqual(await page.evaluate(() => window.violations), [], label + " CSP");
  assert.deepEqual(errors, [], label);
}


export async function replaceSource(page, source) {
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(source);
}

export async function paste(page, reply) {
  await button(page, "Build").click();
  await button(dialog(page), "Paste prompt").click();
  await page.getByLabel("Assistant reply").fill(JSON.stringify({ body: reply }));
  await button(page, "Verify reply").click();
  await page.getByText("Build finished").first().waitFor();
}
