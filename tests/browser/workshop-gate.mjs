// AC-EMB-20. Exercise the production page and prove each assertion against a source fault.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { cp, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { chromium } from "playwright-core";
import { instrument, observeRequests, safeRequest } from "./workshop-page.mjs";
import { serve } from "../../apps/workshop/scripts/serve.mjs";
import { stagedRuntime } from "../../apps/workshop/scripts/runtime.mjs";

const start = performance.now();
const builds = new Set();
let expired = false;
const watchdog = setTimeout(async () => {
  expired = true;
  console.error("Workshop gate deadline");
  process.exitCode = 1;
  setTimeout(() => process.exit(1), 8000).unref();
  for (const build of builds) build.child.kill("SIGKILL");
  await Promise.allSettled(builds);
  await browser?.close();
}, 120_000);
let browser;
const [dist, stage] = process.argv.slice(2).map(path => resolve(path));
const root = fileURLToPath(new URL("../../", import.meta.url));
const app = join(root, "apps/workshop");
const failure = "We couldn't change steps. Your answers are still here. Try again.";
const longName = "W".repeat(80);

// Capture the actual runtime callback and event before termination. A terminated
// Worker cannot post again, but an already queued event can reach this callback.
function probeWorker(mode) {
  const probe = window.probe = { mode, calls: [], loads: 0, retired: 0, delivered: 0 };
  window.Worker = class extends Worker {
    set onmessage(handler) {
      super.onmessage = event => {
        if (probe.mode === "hold-" + event.data.operation) {
          probe.mode = "";
          probe.release = () => {
            delete probe.release;
            handler.call(this, event);
            probe.delivered++;
          };
        } else handler.call(this, event);
      };
    }
    terminate() {
      probe.retired++;
      super.terminate();
    }
    postMessage(message, transfer) {
      if (message.operation === "load") {
        probe.loads++;
        if (probe.mode === "stop") {
          probe.mode = "";
          this.terminate();
          this.dispatchEvent(new ErrorEvent("error"));
          return;
        }
      }
      if (message.operation === "call") {
        probe.calls.push(["Advance", "Back", "StartOver"][message.slot]);
        if (probe.mode === "silent") {
          probe.mode = "";
          probe.limits = Object.fromEntries(JSON.parse(new TextDecoder().decode(message.limits)));
          return;
        }
      }
      super.postMessage(message, transfer);
    }
  };
}

const groups = {
  Attendance: ["How will you attend?", "In person", "Online"],
  Equipment: ["Workshop kit", "Bring my own", "Borrow a kit"],
  Team: ["How will you work?", "Work solo", "Join a team"],
};
const heading = (page, name) => page.getByRole("heading", { name, exact: true }).waitFor();
const button = (page, name) => page.getByRole("button", { name, exact: true });
const next = page => button(page, "Continue").click();
const held = page => page.waitForFunction(() => !!probe.release);
const release = page => page.evaluate(() => probe.release());

async function labels(page, check, step, invalid) {
  const session = await page.context().newCDPSession(page);
  const { nodes } = await session.send("Accessibility.getFullAXTree");
  const { root } = await session.send("DOM.getDocument", { depth: -1 });
  await session.detach();
  const controls = [];
  function visit(node) {
    if (["INPUT", "BUTTON"].includes(node.nodeName)) {
      controls.push(nodes.find(n => !n.ignored && n.backendDOMNodeId === node.backendNodeId));
    }
    node.children?.forEach(visit);
  }
  visit(root);
  const find = (role, name) => nodes.find(n => !n.ignored && n.role.value === role && n.name?.value === name);
  const property = (node, key) => node?.properties.find(p => p.name === key)?.value.value;
  check("language", await page.evaluate(() => document.documentElement.lang === "en"));
  check("structure", property(find("heading", step), "level") === 1 && await page.locator("h1").count() === 1);
  const labels = await page.evaluate(() => [...document.querySelectorAll("button,input")].map(el => [
    el.tagName === "BUTTON" ? "button" : el.type === "radio" ? "radio" : "textbox",
    (el.labels?.[0] ?? el).innerText.trim(),
  ]));
  const expected = ["Start over"];
  if (step === "Attendance") expected.push("Your name");
  if (groups[step]) {
    const [legend, ...choices] = groups[step];
    const group = find("radiogroup", legend);
    const radios = page.getByRole("radiogroup", { name: legend }).getByRole("radio");
    check("group", group && await radios.count() === choices.length &&
      await page.locator("legend").innerText() === legend);
    expected.push(...choices);
  }
  if (step === "Team" && await page.locator("#team").count()) expected.push("Team name");
  if (step !== "Attendance") expected.push("Back");
  if (step !== "Review") expected.push("Continue");
  check("role", controls.length === labels.length && labels.every(([role], i) => controls[i]?.role.value === role));
  check("name", labels.length === expected.length &&
    labels.every(([, name], i) => name === expected[i] && controls[i]?.name?.value === name));
  if (invalid) {
    const node = invalid === "name" || invalid === "team"
      ? find("textbox", invalid === "name" ? "Your name" : "Team name") : find("radiogroup", groups[step][0]);
    const error = await page.locator(".error").innerText();
    check("invalid", property(node, "invalid") === "true");
    check("description", error.length > 0 && node.description?.value === error &&
      (node.role.value !== "radiogroup" || groups[step].slice(1).every(name => find("radio", name)?.description?.value === error)));
  }
}

async function keyboard(page, check, online) {
  const dark = await page.evaluate(() => matchMedia("(prefers-color-scheme: dark)").matches);
  const key = value => page.keyboard.press(value);
  async function focused(selector, rule) {
    const [active, visible] = await page.evaluate(measure, selector);
    check(rule, active, selector);
    check(dark ? "dark-outline" : "outline", visible, selector);
  }
  async function tab(selector, reverse = false) {
    await key(reverse ? "Shift+Tab" : "Tab");
    await focused(selector, "order");
  }
  async function step(name) {
    await heading(page, name);
    await focused("h1", "heading");
    await labels(page, check, name);
    await tab(".reset", true);
  }
  async function refused(name, field, selector) {
    await page.locator("#error-" + field).waitFor();
    await focused(selector, field === "name" || field === "team" ? "text-focus" : "radio-focus");
    await labels(page, check, name, field);
  }
  const back = "footer button[type=button]";
  await labels(page, check, "Attendance");
  await tab(".reset");
  await tab("#name");
  await tab("[value=in_person]");
  await tab(".primary");
  await key("Enter");
  await refused("Attendance", "name", "#name");
  await page.keyboard.type("Ada");
  await key("Enter");
  await refused("Attendance", "attendance", "[value=in_person]");
  await key("Space");
  if (online) await key("ArrowDown");
  await tab(".primary");
  await key("Space");
  if (!online) {
    await step("Equipment");
    await tab("[value=own]");
    await tab(back);
    await tab(".primary");
    await key("Enter");
    await refused("Equipment", "kit", "[value=own]");
    await key("Space");
    await tab(back);
    await tab(".primary");
    await key("Enter");
  }
  await step("Team");
  await tab("[value=solo]");
  await tab(back);
  await tab(".primary");
  await key("Space");
  await refused("Team", "grouping", "[value=solo]");
  await key("Space");
  if (!online) {
    await key("ArrowRight");
    await tab("#team");
    await tab(back);
    await tab(".primary");
    await key("Enter");
    await refused("Team", "team", "#team");
    await page.keyboard.type("Bees");
    await key("Enter");
  } else {
    await tab(back);
    await tab(".primary");
    await key("Enter");
  }
  await step("Review");
  const answers = await page.locator("dd").allTextContents();
  check("route", JSON.stringify(answers) === JSON.stringify(online
    ? ["Ada", "Online", "Work solo"] : ["Ada", "In person", "Bring my own", "Join a team", "Bees"]));
  await tab(back);
  await key("Space");
  await step("Team");
  await key("Enter");
  await step("Attendance");
}

// Compare line boxes as well as controls. A wrapped answer may span many lines
// and a clipped line need not increase the document's scroll width.
function measure(selector) {
  const boxes = [];
  const issues = {};
  const root = document.documentElement;
  if (root.scrollWidth > root.clientWidth) issues.overflow = root.scrollWidth;
  // Composite the foreground and its comparison surface through the same
  // ancestor layers. Group opacity applies after painting each background.
  function contrast(el, color, outline = false) {
    const rgba = value => value.match(/[\d.]+/g).map(Number);
    function paint(pixel) {
      let [r, g, b, alpha = 1] = pixel;
      let rgb = [r, g, b].map(c => c * alpha);
      for (let node = el; node; node = node.parentElement) {
        const style = getComputedStyle(node);
        const bg = rgba(style.backgroundColor);
        const weight = outline && node === el ? 0 : (bg[3] ?? 1) * (1 - alpha);
        rgb = rgb.map((c, i) => (c + bg[i] * weight) * style.opacity);
        alpha = (alpha + weight) * style.opacity;
      }
      const linear = rgb.map(c => c / 255 + 1 - alpha)
        .map(c => c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4);
      return .2126 * linear[0] + .7152 * linear[1] + .0722 * linear[2];
    }
    const a = paint(rgba(color)), b = paint([0, 0, 0, 0]);
    return (Math.max(a, b) + .05) / (Math.min(a, b) + .05);
  }
  if (selector) {
    const el = document.activeElement;
    const style = getComputedStyle(el);
    return [el.matches(selector), style.outlineStyle !== "none" && parseFloat(style.outlineWidth) > 0 &&
      contrast(el, style.outlineColor, true) >= 3];
  }
  function box(el, rect) {
    const label = el.id || el.className || el.tagName;
    if (!rect.width || !rect.height || rect.top + scrollY < 0 ||
        rect.left < -1 || rect.right > root.clientWidth + 1) issues.overflow = label;
    for (let parent = el; parent; parent = parent.parentElement) {
      const bounds = parent.getBoundingClientRect();
      const style = getComputedStyle(parent);
      if ((style.overflowX !== "visible" && (rect.left < bounds.left - 1 || rect.right > bounds.right + 1)) ||
          (style.overflowY !== "visible" && (rect.top < bounds.top - 1 || rect.bottom > bounds.bottom + 1))) {
        issues.clip = label;
      }
    }
    for (const [other, prev] of boxes) {
      if (other === el || el.contains(other) || other.contains(el)) continue;
      if (rect.left < prev.right - 1 && rect.right > prev.left + 1 &&
          rect.top < prev.bottom - 1 && rect.bottom > prev.top + 1) issues.overlap = label + "/" + other.tagName;
    }
    boxes.push([el, rect]);
  }
  const announcement = document.querySelector('[role=status] > span.visually-hidden');
  for (const el of document.querySelectorAll("html,body,main,main *:not(svg *)")) {
    if (el === announcement) continue;
    const style = getComputedStyle(el);
    if (style.clipPath !== "none" || style.clip !== "auto") issues.clip = el.tagName;
    const rect = el.getBoundingClientRect();
    if (el.matches("button,.choice")) {
      if (rect.height < (el.matches(".reset") ? 24 : 44)) issues.target = el.innerText;
    }
    if (el.matches("svg,button,input,.choice,.progress span")) box(el, rect);
    const text = [...el.childNodes].filter(n => n.nodeType === Node.TEXT_NODE && n.textContent.trim());
    if (!text.length && !el.matches("input[type=text]")) continue;
    if (!el.checkVisibility({ opacityProperty: true, visibilityProperty: true }) || !rect.width || !rect.height ||
        el.classList.contains("visually-hidden")) issues.visible = el.tagName;
    if (parseFloat(style.lineHeight) < parseFloat(style.fontSize)) issues.lines = el.tagName;
    const ratio = contrast(el, style.color);
    if (ratio < 4.5) issues.contrast = el.tagName + " " + ratio;
    for (const node of text) {
      const range = document.createRange();
      range.selectNodeContents(node);
      const lines = [...range.getClientRects()];
      if (!lines.some(line => line.width)) issues.visible = el.tagName;
      for (const line of lines) if (line.width) box(el, line);
    }
  }
  return { issues, count: boxes.length, dark: matchMedia("(prefers-color-scheme: dark)").matches };
}

async function phone(page, check) {
  async function inspect(state) {
    const { issues, count, dark } = await page.evaluate(measure);
    assert.ok(count > 0 && await page.locator("button").count(), "empty phone page");
    for (const rule of ["visible", "lines", "overflow", "clip", "overlap", "target", "contrast"]) {
      check(dark && rule === "contrast" ? "dark-contrast" : rule, !issues[rule], state + " " + issues[rule]);
    }
  }
  async function error(field) {
    await next(page);
    await page.locator("#error-" + field).waitFor();
    await inspect(field + "-error");
  }
  await inspect("attendance");
  await error("name");
  await page.locator("#name").fill(longName);
  await error("attendance");
  await page.getByLabel("In person").check();
  await next(page);
  await heading(page, "Equipment");
  await inspect("equipment");
  await error("kit");
  await page.getByLabel("Borrow a kit").check();
  await next(page);
  await heading(page, "Team");
  await inspect("team");
  await error("grouping");
  await page.getByLabel("Join a team").check();
  await error("team");
  await page.locator("#team").fill("Bees");
  await inspect("team-name");
  await page.evaluate(() => { probe.mode = "silent"; });
  await next(page);
  await page.getByText(failure, { exact: true }).waitFor();
  await inspect("failed-step");
  await next(page);
  await heading(page, "Review");
  assert.equal(await page.locator("dd").first().innerText(), longName);
  await inspect("review");
}

async function equipment(page) {
  await page.locator("#name").fill("Ada");
  await page.getByLabel("In person").check();
  await next(page);
  await heading(page, "Equipment");
  await page.getByLabel("Bring my own").check();
}

async function overlap(page, check, action) {
  await equipment(page);
  await page.evaluate(() => {
    probe.mode = "hold-call";
    probe.calls = [];
    probe.events = [];
    for (const type of ["click", "keydown"]) document.addEventListener(type, e => {
      if (e.repeat || e.target.matches("button")) probe.events.push(e.repeat ? "repeat" : e.target.innerText);
    }, true);
  });
  if (action === "double") await button(page, "Continue").dblclick();
  else {
    if (action === "held") {
      await page.keyboard.press("Tab");
      await page.keyboard.press("Tab");
      assert.ok(await button(page, "Continue").evaluate(el => el === document.activeElement));
      await page.keyboard.down("Enter");
    } else await next(page);
    await held(page);
    if (action === "back") {
      const bounds = await button(page, "Back").boundingBox();
      await page.mouse.click(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
    } else {
      await page.keyboard.down("Enter");
      await page.keyboard.up("Enter");
    }
  }
  await held(page);
  const events = await page.evaluate(() => probe.events);
  assert.ok(action === "double" ? events.filter(e => e === "Continue").length === 2 :
    events.includes(action === "back" ? "Back" : "repeat"), "missing input " + action);
  check(action, await page.evaluate(() => probe.calls.join() === "Advance" && document.querySelector("h1").innerText === "Equipment" &&
    document.querySelector('[role=status]').innerText === "Checking your step…"));
  await release(page);
  await heading(page, "Team");
  check(action, await page.evaluate(() => probe.calls.join() === "Advance" && probe.delivered === 1));
}

async function recovery(page, check) {
  await page.getByRole("alert").waitFor();
  check("load", await page.getByRole("alert").innerText() === "We couldn't load the workshop form. Nothing was sent or saved.");
  await button(page, "Try again").click();
  await page.locator("h1,[role=alert]").waitFor();
  check("retry", await page.evaluate(() => probe.loads === 2 && document.querySelector("h1")?.innerText === "Attendance"));
}

async function deadline(page, check) {
  await equipment(page);
  await next(page);
  await heading(page, "Team");
  await page.getByLabel("Join a team").check();
  await page.locator("#team").fill("Bees");
  await page.evaluate(() => { probe.mode = "silent"; });
  await next(page);
  await page.waitForFunction(() => probe.limits);
  check("deadline", await page.evaluate(() => probe.limits.run_ms === "2000"));
  await page.getByText(failure, { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => probe.calls), ["Advance", "Advance", "Advance"]);
  assert.equal(await page.evaluate(() => probe.retired), 1);
  check("draft", await page.locator("#team").inputValue() === "Bees");
  await next(page);
  await page.waitForFunction(() => probe.loads === 2 && !document.querySelector('[aria-disabled=true]'));
  check("resume", await page.locator("h1").innerText() === "Review" &&
    (await page.locator("dd").allTextContents()).join("/") === "Ada/In person/Bring my own/Join a team/Bees");
}

async function reset(page, check, startup) {
  if (!startup) {
    await equipment(page);
    await page.evaluate(() => { probe.mode = "hold-call"; });
    await next(page);
  }
  await held(page);
  await button(page, "Start over").click();
  if (startup) {
    check("startup", await page.getByRole("status").innerText() === "Starting over…");
    await release(page);
  }
  await heading(page, "Attendance");
  const state = () => page.evaluate(() => [
    document.querySelector("h1")?.innerText, document.querySelector("#name")?.value,
    document.querySelectorAll(":checked").length, document.activeElement.tagName,
    document.querySelector("[role=status]").textContent,
  ]);
  const fresh = ["Attendance", "", 0, "H1", ""];
  assert.deepEqual(await state(), fresh);
  const { loads, calls } = await page.evaluate(() => ({ loads: probe.loads, calls: probe.calls }));
  if (startup) check("startup", loads === 1 && calls.join() === "StartOver");
  else {
    assert.equal(loads, 2);
    assert.deepEqual(calls, ["Advance", "Advance", "StartOver"]);
    await release(page);
  }
  assert.equal(await page.evaluate(() => probe.delivered), 1);
  check(startup ? "startup" : "late", JSON.stringify(await state()) === JSON.stringify(fresh));
}

async function exercise(browser, dir, scenario, only, width = 320, colorScheme = "light") {
  const manifest = JSON.parse(await readFile(join(dir, "manifest.json"), "utf8"));
  const initial = new Set(Object.keys(manifest).map(name => name === "index.html" ? "/" : "/" + name));
  const server = await serve(dir);
  const origin = "http://127.0.0.1:" + server.address().port;
  const requests = observeRequests(server);
  const { page, clean } = await instrument(browser, origin, {
    viewport: { width: scenario === phone ? width : 1440, height: 900 }, colorScheme, timeout: 12_000,
  });
  function check(rule, pass, detail = "") {
    if (!only || only === rule) assert.ok(pass, "AC-EMB-20 " + rule + (only ? "" : " " + detail));
  }
  try {
    await page.addInitScript(probeWorker, scenario === recovery ? "stop" : scenario === startup ? "hold-load" : "");
    await page.goto(origin);
    if (scenario !== recovery && scenario !== startup) await heading(page, "Attendance");
    await scenario(page, check);
    await clean(check);
    // Each asset loads once. Only the versioned Worker scripts may be fetched again.
    check("network", requests.every(request =>
      (initial.delete(request.url) || workerScripts.has(request.url)) &&
      safeRequest(request, ["Ada", "Bees", longName])) && initial.size === 0);
  } finally {
    await page.close();
    server.close();
    server.closeAllConnections();
  }
}

const inPerson = (page, check) => keyboard(page, check, false);
const online = (page, check) => keyboard(page, check, true);
const startup = (page, check) => reset(page, check, true);
const actions = ["double", "held", "back"].map(action => (page, check) => overlap(page, check, action));

async function clean(browser) {
  const cases = [inPerson, online, recovery, deadline, startup, reset, ...actions].map(run => [run]);
  cases.push([inPerson, undefined, 1440, "dark"], [online, undefined, 1440, "dark"]);
  for (const width of [320, 390]) {
    for (const scheme of ["light", "dark"]) cases.push([phone, undefined, width, scheme]);
  }
  await pool(cases, args => exercise(browser, dist, ...args));
}

async function pool(items, run) {
  const queue = items.values();
  const results = await Promise.allSettled(Array.from({ length: 4 }, async () => {
    for (const item of queue) {
      if (expired) break;
      await run(item);
    }
  }));
  for (const result of results) if (result.status === "rejected") throw result.reason;
}

// Each edit must match exactly once. The overlap faults remove the UI guard:
// even when the port ignores the duplicate, the UI must keep the first request.
const view = "src/App.svelte", css = "src/style.css", port = "src/form-port.ts";
const unguarded = [view, 'if (pending && kind !== "start_over") return;', ""];
const faults = [
  ["order", inPerson, [view, 'class="reset"', 'class="reset" tabindex="-1"']],
  ["route", online, [view, "{label(entry.field, entry.value)}", "{entry.value}"]],
  ["structure", inPerson, [view, "<header>", "<header><h1>Workshop</h1>"]],
  ["language", inPerson, ["index.html", 'lang="en"', 'lang=""']],
  ["role", inPerson, [view, 'type="text"', 'type="text" role="searchbox"']],
  ["name", inPerson,
    [view, 'class="reset"', 'class="reset" aria-label={page === "attendance" ? "Start over" : "Back"}'],
    [view, 'onclick={() => submit("back")}', 'aria-label="Start over" onclick={() => submit("back")}']],
  ["group", inPerson, [view, 'role="radiogroup"', 'role="radiogroup" aria-label="Other"']],
  ["invalid", inPerson, [view, 'aria-invalid={invalid} aria-describedby={invalid ? "error-" + field : undefined} />',
    'aria-invalid="false" aria-describedby={invalid ? "error-" + field : undefined} />']],
  ["description", inPerson, [view, 'aria-describedby={invalid ? "error-" + field : undefined} />', "/>"]],
  ["heading", inPerson, [view, "else heading?.focus();", "else heading?.blur();"]],
  ["text-focus", inPerson, [view, 'input[aria-invalid="true"], fieldset', "fieldset"]],
  ["radio-focus", inPerson, [view, ', fieldset[aria-invalid="true"] input', ""]],
  ["outline", inPerson, [css, "3px solid var(--focus)", "none"]],
  [["contrast", "dark-contrast"], [phone, phone], [css, "#a52232", "#a522320d"], [css, "#f0f8fa", "#13232f"]],
  ["contrast", phone, [css, "form { display:", "form { opacity: .1; display:"]],
  ["visible", phone, [view, "<legend>", '<legend class="visually-hidden">']],
  ["lines", phone, [css, ".error { color:", ".error { line-height: .6; color:"]],
  ["clip", phone, [css, ".error { color:", ".error { clip-path: inset(50%); color:"]],
  ["clip", phone, [css, ".error { color:", ".error { clip: rect(0,0,0,0); color:"]],
  [["outline", "dark-outline"], [inPerson, inPerson], [css, "#2850d4", "#f6fafb"], [css, "#ffcc76", "#13232f"]],
  ["overflow", phone, [css, "dd, dt {", "dd { position: relative; top: -2000px; } dd, dt {"]],
  ["overflow", phone, [css, "max-width: 35rem", "min-width: 40rem"]],
  ["clip", phone, [css, ".error { color:", ".error { height: 4px; overflow: hidden; color:"]],
  ["overlap", phone, [css, "margin: .75rem 0", "margin: -1rem 0"]],
  ["target", phone, [css, "min-width: auto;", "min-width: auto; min-height: 20px; height: 20px;"]],
  ["target", phone, [css, ".choice { gap:", ".choice { height: 40px; min-height: 0; gap:"]],
  ["target", phone, [css, "min-height: 48px", "height: 40px"]],
  ["double", actions[0], [port, "next = result.value;",
    'next = result.value; if (committed.page === "equipment") void invokeGoal(loaded.value.goals, committed, req.event, { limits: CALL_LIMITS });']],
  [["double", "held", "back"], actions, unguarded],
  ["load", recovery, ["src/copy.ts", "We couldn't load", "We loaded"]],
  ["retry", recovery, [view, 'result.ok ? "ready" : "failed"', '"failed"']],
  ["deadline", deadline, [port, "run_ms: 2_000", "run_ms: 1_970"]],
  ["deadline", deadline, [port, "run_ms: 2_000,", ""]],
  ["startup", startup, [port, "goals.g_53746172744f766572({ state }", "goals.g_4261636b({ state, draft: state.answers }"]],
  ["draft", deadline, [view, "else status = copy.status.stepFailed;", 'else { draft.team = ""; status = copy.status.stepFailed; }']],
  ["resume", deadline, [port, "if (retire) program = null;",
    'if (retire) { program = null; committed = initial; }']],
  ["startup", startup, [view, 'if (pending && kind', 'if (startup === "loading") return; if (pending && kind']],
  ["storage", reset, [view, "event = { kind };",
    'if (pending) localStorage.setItem("name", draft.name); event = { kind };']],
  // Keep the old runtime alive AND bypass both post-call ownership checks.
  // The settled submission cannot resolve twice, but listeners would see stale state.
  ["late", reset,
    [port, "if (current) {\n      req.controller.abort();\n      disposeProgram(current);\n    }", ""],
    [port, "if (active !== req) return;\n      if (!result.ok)", "if (!result.ok)"],
    [port, "if (active !== req) return;\n    committed = next;", "committed = next;"]],
];

async function broken(browser, scratch, [rule, scenario, ...edits]) {
  const dir = await mkdtemp(join(scratch, rule + "-"));
  const copy = join(dir, "apps/workshop");
  await mkdir(copy, { recursive: true });
  for (const file of ["index.html", "_headers", "package.json", "scripts", "src"]) {
    await cp(join(app, file), join(copy, file), { recursive: true });
  }
  await symlink(join(app, "node_modules"), join(copy, "node_modules"), "junction");
  await symlink(join(root, "examples"), join(dir, "examples"), "junction");
  await symlink(join(root, "crates"), join(dir, "crates"), "junction");
  for (const [file, from, to] of edits) {
    const path = join(copy, file);
    const source = await readFile(path, "utf8");
    assert.equal(source.split(from).length, 2, "expected one match for " + rule);
    await writeFile(path, source.replace(from, to));
  }
  const out = join(dir, "dist");
  if (expired) return;
  const build = promisify(execFile)(process.execPath, ["scripts/build.mjs", stage, out], {
    cwd: copy, timeout: 30_000, killSignal: "SIGKILL",
  });
  builds.add(build);
  try {
    await build;
  } finally {
    builds.delete(build);
  }
  // Independent checks on the same build each need their own named failure.
  const rules = [rule].flat(), scenarios = [scenario].flat();
  for (const [i, name] of rules.entries()) {
    const scheme = name.startsWith("dark-") ? "dark" : "light";
    await assert.rejects(exercise(browser, out, scenarios[i], name, 320, scheme), {
      name: "AssertionError", code: "ERR_ASSERTION", message: "AC-EMB-20 " + name,
    }, "surviving fault " + name);
  }
}

const workerScripts = new Set();
const scratch = await mkdtemp(join(tmpdir(), "workshop-gate-"));
try {
  const { runtimeDir } = await stagedRuntime(stage, dist);
  workerScripts.add("/" + runtimeDir + "/pure-worker.mjs");
  workerScripts.add("/" + runtimeDir + "/velme_web.js");
  browser = await chromium.launch();
  await clean(browser);
  await pool(faults, fault => broken(browser, scratch, fault));
} finally {
  try {
    await browser?.close();
  } finally {
    await rm(scratch, { recursive: true, force: true });
    clearTimeout(watchdog);
  }
}
if (expired) process.exit(1);
console.log("Workshop browser gate passed (seconds, info only)", (performance.now() - start) / 1000);
