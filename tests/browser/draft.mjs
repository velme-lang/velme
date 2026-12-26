// A draft waits outside the project until its parts are confirmed (R-WEB-19, AC-WEB-19), in the shipped site through
// `window.velme`. The page's own cards for a draft are describe.mjs's.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { browser, button, clean, dialog, errors, pool, press, site, tab, unpack, visit } from "./share-lib.mjs";

const watchdog = setTimeout(() => { console.error("draft deadline"); process.exit(1); }, 90_000);
const captures = process.env.VELME_CAPTURE;
const header = "language: velme/0.4\n";

const program = `${header}
# COMMENTMARK
goal Labelmark(n: Number) -> Text:
    plan: "LABELPLAN Write a word and n."
    check:
        - result != "LABELCHECK"
    examples:
        - Labelmark(1) == "LABELONE 1"
        - Labelmark(2) == "LABELTWO 2"

goal Rootmark(n: Number) -> Text:
    call:
        label = Labelmark(n)
    plan: "MAINPLAN Give the label."
    check:
        - result != "MAINCHECK"
    examples:
        - Rootmark(3) == "MAINONE 3"
`;
const from = { reply: "PROSEMARK\n\n```velme\n" + program + "```\n", sample: "SAMPLEMARK\n" };
const marks = ["COMMENTMARK", "PROSEMARK", "SAMPLEMARK", "LABELPLAN", "LABELCHECK", "LABELONE", "LABELTWO", "MAINPLAN", "MAINCHECK", "MAINONE",
  "Labelmark", "Rootmark"];

const act = (page, name, ...args) => page.evaluate(([name, args]) => window.velme.drafts[name](...args), [name, args]);
const done = async (page, name, ...args) => assert.deepEqual(await act(page, name, ...args), { status: "done" }, name + " " + args);
const current = page => page.evaluate(() => window.velme.drafts.current);
// The editor's text; it draws every line of a program this short.
const text = page => page.locator(".cm-line").evaluateAll(lines => lines.map(line => line.textContent).join("\n"));
// The project's source, which the editor shows.
async function source(page) {
  const { source } = await current(page);
  assert.equal(await text(page), source, "the editor shows the assembled source");
  return source;
}
const shows = (page, mark) => page.locator(".cm-content").filter({ hasText: mark }).waitFor();
const holds = (text, expected, label) => {
  assert.ok(text.length, label + " is empty");
  assert.deepEqual(marks.filter(mark => text.includes(mark)), expected, label);
};

// Every message to a Worker from here on, as text. `draftFault` says what happens to the next drafting request.
const watch = page => page.evaluate(() => {
  window.sent = [];
  const { postMessage } = Worker.prototype;
  Worker.prototype.postMessage = function (data, transfers) {
    window.sent.push([data.op, Object.values(data).map(value => value instanceof Uint8Array ? new TextDecoder().decode(value) :
      value instanceof ArrayBuffer ? "" : JSON.stringify(value)).join("\n")]);
    const fault = data.op === "draft" && window.draftFault;
    if (fault) window.draftFault = "";
    if (fault === "lose") return;
    return postMessage.call(this, data, transfers);
  };
});
const sent = (page, ...ops) => page.evaluate(ops => window.sent.filter(([op]) => ops.includes(op)), ops);
// An edit's own Check starts 700 ms later. Its end is the newest status line of the revision.
const checked = page => page.waitForFunction(() => /^Check (finished|· problems found)/.test(document.querySelector("footer [role=status]").textContent));

// What the open Share dialog's link holds.
const linked = async page => unpack(new URL(await dialog(page).getByLabel("Project link").inputValue()).hash);

async function ready() {
  const page = await visit();
  await page.waitForFunction(() => window.velme?.drafts);
  return page;
}

async function started() {
  const page = await ready();
  await watch(page);
  await done(page, "start", from);
  await page.locator(".cm-content").waitFor();
  return page;
}

// Each step, and what every way out of the page holds of a draft whose other parts wait or were rejected.
async function steps() {
  const page = await started();
  assert.equal(await source(page), header);
  // The draft's own view shows every item; nothing else does.
  holds(await page.evaluate(() => {
    const view = document.querySelector(".draft-view");
    view.hidden = true;
    const text = document.querySelector(".shell").innerText;
    view.hidden = false;
    return text;
  }), [], "the page of a new draft, outside the draft view");
  await button(page, "Show results").click();
  assert.equal(await page.locator("header .title").innerText(), "Draft • modified");
  assert.deepEqual((await current(page)).items.map(({ id, marks }) => [id, marks.length]),
    [["g0", 0], ["g0.check0", 0], ["g0.example0", 0], ["g0.example1", 0], ["g1", 0], ["g1.check0", 0], ["g1.example0", 0]]);

  assert.equal((await act(page, "confirm", "g1")).message, "Confirm Labelmark first.");
  assert.equal((await act(page, "confirm", "g0.example0")).message, "Confirm Labelmark first.");
  assert.equal(await source(page), header);

  // Confirm a goal. Nothing of it can be built before one of its examples is confirmed.
  await done(page, "confirm", "g0");
  holds(await source(page), ["LABELPLAN", "Labelmark"], "a confirmed goal");
  await checked(page);
  await button(page, "Build").click();
  await button(dialog(page), "Paste prompt").click();
  await page.waitForFunction(() => /^(Build|Paste) ·/.test(document.querySelector("footer [role=status]").textContent));
  assert.deepEqual(await sent(page, "paste_begin", "build"), [], "no prompt is made");
  await tab(page, "Lock").click();
  await page.getByText("Confirm an example of Labelmark first.").waitFor();
  assert.equal(await page.locator(".paste-panel").count(), 0);
  if (captures) await page.screenshot({ path: join(captures, "draft-1440-refused-build.png") });
  await clean(page, "a refused build");

  // An edit keeps every digit, and waits with its example.
  const long = "12345678901234567890.12345678";
  await done(page, "edit", "g0.example0", { inputs: { n: long }, expected: '"EDITED 1"' });
  assert.ok(!(await source(page)).includes("EDITED"));
  await done(page, "confirm", "g0.example0");
  assert.match(await source(page), new RegExp(`Labelmark\\(${long}\\) == "EDITED 1"`));
  await done(page, "edit", "g0.example0", { expected: '"EDITED 2"' });
  assert.match(await source(page), /Labelmark\(1\) == "EDITED 2"/);
  const before = await source(page);
  const wrong = await act(page, "edit", "g0.example0", { expected: "7" });
  assert.deepEqual([wrong.status, wrong.errors.map(({ error, item }) => [error, item])], ["refused", [["value", "g0.example0"]]]);
  // A lone half of a surrogate pair is JSON to the page and to no other reader.
  assert.deepEqual(await act(page, "edit", "g0.example0", { expected: '"\\ud800"' }),
    { status: "refused", message: "This isn't a JSON value.", input: null });
  assert.equal(await source(page), before, "a refused step changes nothing");

  // Reject one part and leave the rest waiting.
  await done(page, "confirm", "g0.check0");
  holds(await source(page), ["LABELPLAN", "LABELCHECK", "Labelmark"], "a confirmed check");
  await done(page, "reject", "g0.check0");
  await checked(page);
  const kept = ["LABELPLAN", "Labelmark"];
  holds(await source(page), kept, "a rejected check");

  await press(page, "Share");
  holds(JSON.stringify(await linked(page)), kept, "the link");
  const [download] = await Promise.all([page.waitForEvent("download"), button(dialog(page), "Download project (.zip)").click()]);
  holds((await readFile(await download.path())).toString("latin1"), kept, "the ZIP");
  await button(dialog(page), "Close").click();

  await button(page, "Build").click();
  await button(dialog(page), "Paste prompt").click();
  await button(page, "Copy prompt").click();
  await page.getByText("Prompt copied").waitFor();
  holds(await page.evaluate(() => navigator.clipboard.readText()), kept, "the build prompt");
  assert.equal((await act(page, "confirm", "g1")).status, "busy", "a step doesn't end a build");
  await page.getByLabel("Assistant reply").fill(JSON.stringify({ body: 'return "EDITED 2"' }));
  await button(page, "Verify reply").click();
  await page.getByText("Build finished").first().waitFor();

  for (const [op, text] of await page.evaluate(() => window.sent.filter(([op]) => op !== "draft"))) {
    assert.deepEqual(["MAINPLAN", "MAINONE", "Rootmark"].filter(mark => text.includes(mark)), [], op + " before the root goal is confirmed");
  }

  // The build changed the lock, not the draft: undo goes on from it, and takes back what rests on the goal.
  await done(page, "confirm", "g1");
  await done(page, "confirm", "g1.example0");
  holds(await source(page), ["LABELPLAN", "MAINPLAN", "MAINONE", "Labelmark", "Rootmark"], "both goals");
  await done(page, "undo", "g0");
  assert.equal(await source(page), header);
  const { decided, edits } = await current(page);
  assert.deepEqual(decided, { "g0.check0": "rejected" });
  assert.deepEqual(Object.keys(edits), ["g0.example0"]);
  await checked(page);

  const frames = await page.evaluate(() => window.sent.filter(([op]) => op !== "draft"));
  assert.ok(frames.some(([op]) => op === "check") && frames.some(([op]) => op === "paste_begin"));
  for (const [op, text] of frames) {
    assert.deepEqual(["COMMENTMARK", "PROSEMARK", "SAMPLEMARK", "LABELONE", "LABELTWO", "MAINCHECK"].filter(mark => text.includes(mark)), [], op);
  }
  assert.deepEqual(await page.evaluate(async () => [localStorage.length, sessionStorage.length, document.cookie,
    (await indexedDB.databases()).length, (await caches.keys()).length, location.hash]), [0, 0, "", 0, 0, ""], "nothing is stored");
  await clean(page, "a draft");
  await page.context().close();
}

// The user's typing is never overwritten, a reset can be undone, and leaving asks.
async function typing() {
  const page = await started();
  await done(page, "confirm", "g0");
  const assembled = await source(page);
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.insertText("# mine");
  const typed = await text(page);
  assert.match(typed, /# mine/);
  for (const [name, ...args] of [["confirm", "g0.example0"], ["undo", "g0"], ["reject", "g0"]]) {
    const outcome = await act(page, name, ...args);
    assert.deepEqual([outcome.status, outcome.message], ["refused", "You changed the program yourself. Undo your change to go on with the draft."]);
  }
  assert.equal(await text(page), typed);
  await page.keyboard.press("ControlOrMeta+z");
  assert.equal(await source(page), assembled);
  await done(page, "confirm", "g0.example0");

  await press(page, "Reset");
  await button(dialog(page), "Reset project to how it was opened").click();
  await page.locator(".cm-content").filter({ hasNotText: "LABELPLAN" }).waitFor();
  assert.equal(await source(page), header);
  assert.deepEqual((await current(page)).decided, {});
  await button(page, "Undo reset").click();
  await shows(page, "LABELONE");
  holds(await source(page), ["LABELPLAN", "LABELONE", "Labelmark"], "the reset undone");

  // Undoing everything leaves the source as it was opened, and the draft still counts as unsaved work.
  await done(page, "undo", "g0");
  assert.equal(await source(page), header);
  const other = { reply: program.replaceAll("Labelmark", "Other") };
  assert.deepEqual(await act(page, "start", other), { status: "leaving" });
  await page.getByText("Leaving discards your unsaved changes.").waitFor();
  await button(dialog(page), "Stay").click();
  assert.equal((await current(page)).items[0].content.name, "Labelmark");
  assert.equal(await page.evaluate(() => !dispatchEvent(new Event("beforeunload", { cancelable: true }))), true, "the browser asks too");
  await act(page, "start", other);
  await button(dialog(page), "Discard changes").click();
  await page.waitForFunction(() => window.velme.drafts.current?.items[0].content.name === "Other");

  // Any other project drops the draft.
  await page.evaluate(hash => { location.hash = hash; }, "#gallery=" + encodeURIComponent(site.manifest.gallery[0].source));
  await button(dialog(page), "Discard changes").click();
  await page.waitForFunction(() => !window.velme.drafts.current);
  assert.equal((await act(page, "confirm", "g0")).status, "stale");
  await clean(page, "another project");
  await page.context().close();
}

// The goal a project runs is in its link, its ZIP and every Check. It is the draft's root goal only while that is confirmed.
async function root() {
  const page = await started();
  const runs = async (goal, label) => {
    await page.waitForFunction(() => !document.querySelector("footer [role=status]").textContent.startsWith("Edited"));
    await checked(page);
    const [, check] = (await sent(page, "check")).at(-1);
    assert.equal(check.includes("Rootmark"), goal === "Rootmark", "the Check of " + label);
    await press(page, "Share");
    const link = await linked(page);
    assert.equal(link.goal, goal, "the link of " + label);
    assert.equal(JSON.stringify(link).includes("Rootmark"), goal === "Rootmark", "the link of " + label);
    const [download] = await Promise.all([page.waitForEvent("download"), button(dialog(page), "Download project (.zip)").click()]);
    assert.equal((await readFile(await download.path())).includes("Rootmark"), goal === "Rootmark", "the ZIP of " + label);
    await button(dialog(page), "Close").click();
  };
  await done(page, "confirm", "g0");
  await runs("Main", "a draft whose root goal waits");
  await done(page, "confirm", "g1");
  await runs("Rootmark", "a confirmed root goal");
  await done(page, "reject", "g1");
  await runs("Main", "a rejected root goal");
  await done(page, "confirm", "g1");
  await done(page, "undo", "g0");
  await runs("Main", "a root goal that waits again");
  await done(page, "confirm", "g0");
  await done(page, "confirm", "g1");
  await press(page, "Reset");
  await button(dialog(page), "Reset project to how it was opened").click();
  await page.locator(".cm-content").filter({ hasNotText: "Rootmark" }).waitFor();
  await button(page, "Undo reset").click();
  await shows(page, "Rootmark");
  await runs("Rootmark", "a reset undone");
  await press(page, "Reset");
  await button(dialog(page), "Reset this file").click();
  await page.locator(".cm-content").filter({ hasNotText: "Rootmark" }).waitFor();
  await runs("Main", "a reset draft");
  await clean(page, "the root goal");
  await page.context().close();
}

// The editor's own undo stops at the text a step wrote.
async function history() {
  const page = await started();
  const keys = async (label, ...chords) => {
    const before = await source(page);
    await page.locator(".cm-content").click();
    for (const chord of chords) {
      await page.keyboard.press(chord);
      assert.equal(await text(page), before, label);
    }
  };
  await done(page, "confirm", "g0");
  await done(page, "confirm", "g0.example0");
  await done(page, "reject", "g0.example0");
  await keys("a rejected example stays out", "ControlOrMeta+z", "ControlOrMeta+z");
  await page.keyboard.insertText("typed");
  await page.keyboard.press("ControlOrMeta+z");
  await done(page, "undo", "g0");
  assert.equal(await source(page), header);
  await keys("an undone goal stays out", "ControlOrMeta+z", "ControlOrMeta+Shift+z", "ControlOrMeta+y");
  await clean(page, "the editor's undo");
  await page.context().close();
}

// A reset's undo ends with the next step, also with one that leaves the source as it is.
async function resets() {
  const page = await started();
  await done(page, "confirm", "g0");
  await done(page, "confirm", "g0.example0");
  const reset = async () => {
    await press(page, "Reset");
    await button(dialog(page), "Reset project to how it was opened").click();
    await button(page, "Undo reset").waitFor();
  };
  await reset();
  await done(page, "edit", "g0.example1", { expected: '"KEPT"' });
  await button(page, "Undo reset").waitFor({ state: "detached" });
  await done(page, "reject", "g1");
  const { decided, edits } = await current(page);
  assert.deepEqual([decided, edits["g0.example1"].expected], [{ g1: "rejected" }, '"KEPT"']);
  await reset();
  await button(page, "Undo reset").click();
  await page.waitForFunction(() => window.velme.drafts.current.decided.g1 === "rejected");
  await clean(page, "a reset's undo");
  await page.context().close();
}

// Two ends of the reader's limits: a stop by the user or the clock, and a reply that needs more memory than there is.
async function limits() {
  const page = await started();
  await done(page, "confirm", "g0");
  const kept = await source(page);
  const same = async label => {
    assert.equal(await source(page), kept, label);
    await done(page, "confirm", "g0.example0");
    await done(page, "undo", "g0.example0");
    assert.equal(await source(page), kept, label + ", and the next step works");
  };
  // The request never reaches the Worker, and the page's 30 seconds pass at once. Only this request's timer is short: the
  // Worker that takes the place of the stopped one has its own.
  const stopped = await page.evaluate(async () => {
    const { setTimeout } = window;
    let short = true;
    window.setTimeout = (run, ms, ...args) => {
      const wait = short && ms === 30_000 ? 100 : ms;
      if (wait !== ms) short = false;
      return setTimeout(run, wait, ...args);
    };
    window.draftFault = "lose";
    const outcome = await window.velme.drafts.confirm("g0.example0");
    window.setTimeout = setTimeout;
    return [outcome, window.draftFault];
  });
  assert.deepEqual(stopped, [{ status: "limit", message: "Stopped at the limit." }, ""]);
  await same("after the time limit");

  const cancelled = await page.evaluate(async () => {
    window.draftFault = "lose";
    const step = window.velme.drafts.confirm("g0.example0");
    while (window.draftFault) await new Promise(resolve => setTimeout(resolve, 10));
    window.velme.drafts.stop();
    return [(await step).status, window.sent.filter(([op]) => op === "init").length];
  });
  assert.equal(cancelled[0], "cancelled");
  await same("after a cancel");

  // 128 KiB whose condition holds a type of 29 nested lists thousands of times: over the Worker's 128 MiB.
  const wide = "N".repeat(64), nested = "List<".repeat(29) + wide + ">?".repeat(29);
  const calls = (name, call) => `goal ${name}(w: List<W>) -> Number:\n${call}    plan: "w"\n    examples:\n        - ${name}([]) == 1\n\n`;
  const reply = `${header}\ntype ${wide}:\n    x: Number\n\ntype W where value.f.length >= 0 or (every v in value.f has [v${",v".repeat(62_000)}].length > 0):\n    f: List<${nested}>\n\n` +
    calls("A", "    call:\n        b = B(w)\n") + calls("B", "    call:\n        c = C(w)\n") + calls("C", "");
  const start = performance.now();
  const outcome = await act(page, "start", { reply });
  console.log(`a reply over the memory limit ended after ${Math.round(performance.now() - start)} ms`);
  assert.deepEqual(outcome, { status: "limit", message: "Stopped at the limit." });
  await same("after the memory limit");
  await clean(page, "the limits");
  await page.context().close();
}

// The Worker's own refusals, and how long and how deep it reads.
async function worker() {
  const page = await ready();
  const answers = await page.evaluate(async () => {
    // The page's own Workers, whose replies the controller drops when it asked nothing.
    const workers = window.workers = {};
    const { postMessage } = Worker.prototype;
    Worker.prototype.postMessage = function (data, transfers) {
      if (data.op === "check") workers.build = this;
      if (data.op === "draft") workers.execution = this;
      return postMessage.call(this, data, transfers);
    };
    const { drafts } = window.velme;
    await drafts.excerpt("a\nb\n");
    const worker = workers.execution;
    const answer = window.answer = (data, to = worker) => new Promise(resolve => {
      to.addEventListener("message", ({ data }) => resolve(data), { once: true });
      postMessage.call(to, data);
    });
    const frame = (text = '{"excerpt":{"file":"a"}}') => new TextEncoder().encode(text);
    const ask = data => answer({ op: "draft", workerId: 1, id: "18446744073709551615", frame: frame(), ...data });
    return { good: await ask({}), extra: await ask({ key: 1 }), id: await ask({ id: -1 }), text: await ask({ frame: "{}" }),
      shape: await ask({ frame: frame('{"build":1}') }), big: await ask({ frame: new Uint8Array(32 * 1024 * 1024 + 1) }),
      check: await answer({ op: "check", workerId: 1, id: 1, revision: 1, fileGeneration: 1, frame: frame() }),
      excerpt: await drafts.excerpt("a\r\nb"), blank: await drafts.prompt({ description: " " }),
      prompt: (await drafts.prompt({ description: "ASKED", excerpt: { text: "SHOWN\n", cut: true, line_end: "lf" } })).prompt };
  });
  assert.deepEqual(answers.good, { op: "draft", workerId: 1, id: "18446744073709551615",
    answer: '{"excerpt":{"text":"a","cut":false,"line_end":"none"}}' });
  for (const name of ["extra", "id", "text", "shape", "check"]) assert.equal(answers[name].error, "malformed_protocol", name);
  assert.equal(answers.big.error, "browser_resource_limit");
  assert.deepEqual(answers.excerpt, { status: "done", excerpt: { text: "a\r\nb", cut: false, line_end: "crlf" } });
  assert.deepEqual(answers.blank.errors, [{ error: "blank_description" }]);
  assert.match(answers.prompt, /ASKED[^]*start of a longer sample[^]*SHOWN/);

  const refused = await act(page, "start", { reply: "I can't. PROSEMARK" });
  assert.equal(refused.status, "refused");
  assert.deepEqual(refused.refusals, [{ rule: "no-program", line: 1, column: 1 }]);
  assert.match(refused.retry, /^Velme refused the program\./);
  assert.doesNotMatch(refused.retry, /PROSEMARK/);
  assert.equal(await page.locator(".cm-content").count(), 0, "a refused reply opens nothing");

  // As long a chain as the parser takes. The Worker's stack holds it for the reader as for a Check.
  const deep = `${header}\ngoal Main(n: Number) -> Number:\n    plan: "n"\n    check:\n        - (result${"\n + 0".repeat(250)}) == result\n    examples:\n        - Main(1) == 1\n`;
  await done(page, "start", { reply: deep });
  for (const id of ["g0", "g0.check0", "g0.example0"]) await done(page, "confirm", id);
  await checked(page);
  assert.match(await page.locator("footer [role=status]").first().innerText(), /^Check finished/);
  // The items are nested too deep to come out of the page whole.
  assert.deepEqual(await page.evaluate(() => window.velme.drafts.current.diagnostics), []);

  // The Worker that builds, and holds a key's port, reads no draft.
  assert.equal(await page.evaluate(async () => (await window.answer({ op: "draft", workerId: 1, id: 1,
    frame: new TextEncoder().encode('{"excerpt":{"file":"a"}}') }, window.workers.build)).error), "malformed_protocol");

  // For the report only: a machine's speed is no reason to fail.
  const replies = await Promise.all(["invoices", "customer_totals"].map(name => readFile(`benchmark/p5/${name}/pure/reply.txt`, "utf8")));
  const times = await page.evaluate(async replies => {
    const times = [];
    for (const reply of [...replies, ...replies, ...replies]) {
      const start = performance.now();
      const { status } = await window.velme.drafts.read({ reply });
      if (status !== "done") throw Error(status);
      times.push(Math.round(performance.now() - start));
    }
    return times;
  }, replies);
  console.log("info: reading a typical reply took " + times.join(", ") + " ms");
  await page.context().close();
}

try {
  // A few pages at a time; the one that fills its Worker's memory runs beside the shortest.
  await pool(2, [steps, typing, limits, worker, root, history, resets]);
  assert.deepEqual(errors, []);
} finally {
  clearTimeout(watchdog);
  await browser.close();
  await site.close?.();
}
console.log("draft checks passed");
process.exit(0);
