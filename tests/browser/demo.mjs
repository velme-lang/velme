// AC-WEB-05: the locked live preview (RFC 0008 §7, D-306). The staged production site is driven through its own UI with
// real clicks. A slow state Worker is simulated by delaying only the step message in the page, so the Worker bytes stay
// the verified ones. Every check is run again against a variant of the shipped Stage 1 chunk that breaks exactly the
// rule it names, and must fail there.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chromium } from "playwright-core";
import { serve } from "./pages.mjs";

const deadline = Date.now() + 170_000;
const watchdog = setTimeout(() => { console.error("demo gate deadline"); process.exit(1); }, deadline - Date.now());
const [dir] = process.argv.slice(2);
const site = await serve(dir);
const short = { timeout: 3000 };

// Delay only the step message of the state Worker, and count its creations, terminations and the replies to delayed steps.
function instrument() {
  window.stateDelay = 0;
  window.stateWorkers = 0;
  window.stateTerminated = 0;
  window.delayedReplies = 0;
  window.checks = 0;
  const Original = window.Worker;
  window.Worker = class extends Original {
    constructor(url, options) {
      super(url, options);
      const post = this.postMessage.bind(this);
      if (options?.name !== "state") {
        this.postMessage = (data, transfer) => { if (data?.op === "check") window.checks++; post(data, transfer); };
        return;
      }
      window.stateWorkers++;
      const stop = this.terminate.bind(this);
      // One step is in flight at a time (D-306), so the next step reply after a delayed post answers that step.
      let delayed = false;
      this.addEventListener("message", ({ data }) => {
        if (data?.op === "step" && delayed) { delayed = false; window.delayedReplies++; }
      });
      this.postMessage = (data, transfer) => data?.op === "step" && window.stateDelay > 0
        ? void setTimeout(() => { delayed = true; post(data, transfer); }, window.stateDelay) : post(data, transfer);
      this.terminate = () => { window.stateTerminated++; stop(); };
    }
  };
}

const browser = await chromium.launch({ headless: true });
const problems = [];

async function visit(context) {
  const page = await context.newPage();
  page.on("console", message => { if (message.type() === "error") problems.push(message.text()); });
  page.on("pageerror", error => problems.push(error.message));
  await page.addInitScript(instrument);
  await page.addInitScript({ path: "tests/browser/node_modules/axe-core/axe.min.js" });
  await page.route("**/*", route => new URL(route.request().url()).origin === site.origin ? route.continue() : route.abort());
  await page.goto(site.origin);
  try {
    await page.waitForFunction(() => document.querySelector("#status")?.textContent === "Ready");
  } catch (error) {
    // Say what the page showed instead, so a slow runner and a page that never starts can be told apart.
    const shown = await page.locator("#status").textContent({ timeout: 1000 }).catch(() => "(no #status)");
    error.message += `\n#status: ${JSON.stringify(shown)}; console errors so far: ${JSON.stringify(problems)}`;
    throw error;
  }
  return page;
}

const card = (page, file) => page.locator(".demo-card", { hasText: file });
async function open(page, file = "cart.velme") {
  await card(page, file).click();
  await page.locator(".demo-status").waitFor(short);
}
async function checkDemoLinks(page, file) {
  const ref = process.env.VELME_RELEASE_TAG || "main";
  const base = `https://github.com/velme-lang/velme/blob/${ref}/examples/playground/`;
  const preview = page.getByRole("region", { name: "Live preview", exact: true });
  for (const [name, path] of [["source and tests", file], ["lock", "velme.lock"]]) {
    const link = preview.getByRole("link", { name, exact: true });
    assert.equal(await link.getAttribute("href", short), base + path);
  }
}
// Waits until that many checks have started and the last one finished.
const checked = (page, count) => page.waitForFunction(count => window.checks === count &&
  document.querySelector("footer [role=status]")?.textContent.includes("Check finished"), count, short);
const lines = page => page.locator('.demo ul[data-target="cart.lines"] li').allInnerTexts();
const status = page => page.locator(".demo-status").innerText();
const delay = (page, ms) => page.evaluate(ms => { window.stateDelay = ms; }, ms);
const add = (page, sku) => page.locator(`[data-target="cart.add:${sku}"]`).click();
const counts = page => page.evaluate(() => [window.stateWorkers, window.stateTerminated]);
// Poll from Node: the page's CSP forbids evaluating predicate source.
async function waitLines(page, test) {
  // Generous: a restart instantiates the runtime WASM and runs the untimed warm-up step (D-308), slow under verify load.
  const until = Date.now() + 8000;
  let rows = [];
  while (Date.now() < until) {
    rows = await lines(page);
    if (test(rows)) return rows;
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  throw new assert.AssertionError({ message: "timed out waiting for the cart rows", actual: rows });
}
const waitStatus = (page, text) => page.waitForFunction(text => document.querySelector(".demo-status")?.textContent
  .includes(text), text, short);
const focused = page => page.evaluate(() => document.activeElement?.dataset?.target ?? "");
const wait = (page, ms) => page.evaluate(ms => new Promise(resolve => setTimeout(resolve, ms)), ms);
// The results pane holds everything this slice adds. The editor's own scroller is outside it: a long source makes axe
// flag `.cm-scroller` (contenteditable content does not count as focusable to it), which the short gallery example never
// shows; that is an editor finding, not part of the live preview.
async function axe(page, label) {
  const violations = await page.evaluate(async () => {
    const report = await window.axe.run(document.querySelector(".results"), { runOnly: { type: "tag",
      values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] } });
    return report.violations.map(v => [v.id, v.nodes.map(n => [n.target, n.failureSummary])]);
  });
  assert.deepEqual(violations, [], label);
}

// Each scenario receives a page that has just opened the cart demo.
const scenarios = {
  // Activation starts the state Worker lazily, steps commit state and intents together, an edit never discards a step.
  async steps(page) {
    assert.deepEqual(await lines(page), ["The cart is empty."]);
    await add(page, "green-tea");
    // Arch F4: prices and the total are the state's own Velme number text, never reformatted or computed here.
    await waitLines(page, rows => rows[0]?.includes('Green tea × 1 · 4.5'));
    assert.match(await page.locator('[data-target="cart.total"]').innerText(), /^Total: 4\.5$/);
    await add(page, "mug");
    await waitLines(page, rows => rows[1]?.includes('Mug × 1 · 12'));
    assert.match(await page.locator('[data-target="cart.total"]').innerText(), /^Total: 16\.5$/);
    await page.getByRole("button", { name: "Remove one Mug" }).click();
    await waitLines(page, rows => rows.length === 1);
    await page.locator(".cm-content").click();
    await page.keyboard.type("# edit");
    await page.getByText("Your edits do not change it.").waitFor(short);
    await add(page, "green-tea");
    await waitLines(page, rows => rows[0]?.includes('Green tea × 2'));
    // Finding 4: an edit made while a step is in flight leaves that step's commit unharmed. This scenario runs with a
    // relaxed watchdog (`relaxed` below), so the step can stay in flight long enough for a slow runner to type.
    await delay(page, 500);
    await add(page, "green-tea");
    await page.locator(".cm-content").click();
    await page.keyboard.type("# during");
    await waitLines(page, rows => rows[0]?.includes('Green tea × 3'));
    await delay(page, 0);
    for (let i = 0; i < 3; i++) await page.getByRole("button", { name: "Remove one Green tea" }).click();
    await waitLines(page, rows => rows[0] === 'The cart is empty.');
    await page.waitForFunction(() => document.activeElement?.dataset?.target === "cart.lines", null, short);
    const skus = await page.locator('[data-target^="cart.add:"]').evaluateAll(els => els.map(e => e.dataset.target.slice(9)));
    assert(skus.length >= 21, "a full catalog");
    // One commit at a time: twenty quick clicks could outrun a slow runner's steps and overflow the queue of eight.
    for (const [i, sku] of skus.slice(0, 20).entries()) {
      await add(page, sku);
      await waitLines(page, rows => rows.length === i + 1 && rows[0] !== "The cart is empty.");
    }
    await add(page, skus[20]);
    await page.waitForFunction(() => document.activeElement?.dataset?.target === "cart.total", null, short);
    assert.equal((await lines(page)).length, 20);
  },
  // One in flight, eight waiting, the rest refused with a visible status line.
  async overflow(page) {
    // The card's own check (D-379) ends first: the shortcut below would cancel it on a slow runner (R-WEB-08).
    await checked(page, 1);
    // Relaxed watchdog: nine steps of 400 ms keep the queue full while the Check below runs, even on a slow runner.
    await delay(page, 400);
    const seen = await page.evaluate(async () => {
      const button = document.querySelector('[data-target="cart.add:mug"]');
      for (let i = 0; i < 11; i++) button.click();
      await new Promise(resolve => setTimeout(resolve, 10));
      return document.querySelector(".demo-status").textContent;
    });
    assert.match(seen, /Too many actions are waiting/);
    assert.match(seen, /8 waiting/);
    // Finding 4: the build and execution lane is separate, so a Check finishes while the queue is still full.
    await page.keyboard.press("Control+Shift+Enter");
    await checked(page, 2);
    assert.match(await status(page), /waiting/, "the demo queue was still draining");
    await waitLines(page, rows => rows[0]?.includes('Mug × 9'));
  },
  // A step past 100 ms ends the Worker, keeps the committed state and restarts on the next event.
  async watchdog(page) {
    await add(page, "green-tea");
    // Gate fix: wait for the committed row, not a row count. The empty cart's placeholder is also one row, so a count
    // let the delay below catch this step while it still waited behind the cold start's warm-up.
    await waitLines(page, rows => rows.length === 1 && rows[0].includes('Green tea × 1'));
    await delay(page, 150);
    await add(page, "black-tea");
    await waitStatus(page, "took too long");
    assert.deepEqual(await counts(page), [1, 1], "the Worker was terminated and not yet restarted");
    assert.match((await lines(page)).join("\n"), /^Green tea × 1\b[^\n]*$/, "the committed state is kept");
    assert.notEqual(await focused(page), "cart.total");
    await delay(page, 0);
    await add(page, "black-tea");
    await waitLines(page, rows => rows.length === 2 && rows[0].includes('Green tea × 1') && rows[1].includes('Black tea × 1'));
    assert.deepEqual(await counts(page), [2, 1], "restarted lazily from the committed state");
  },
  async disable(page) {
    await delay(page, 150);
    for (let i = 0; i < 3; i++) {
      await add(page, "mug");
      await waitStatus(page, i < 2 ? "took too long" : "three failed steps");
    }
    assert.equal(await page.locator('[data-target^="cart.add:"]:not([disabled])').count(), 0);
    const before = await counts(page);
    await delay(page, 0);
    // Finding 4: re-enable the control so the click reaches the lane's own disabled guard.
    await page.locator('[data-target="cart.add:mug"]').evaluate(button => { button.removeAttribute("disabled"); button.click(); });
    await wait(page, 300);
    assert.deepEqual(await counts(page), before);
    assert.deepEqual(await lines(page), ["The cart is empty."]);
  },
  // Failures must be consecutive: a commit between them starts the count again.
  async consecutive(page) {
    await delay(page, 150);
    for (let i = 0; i < 2; i++) {
      await add(page, "mug");
      await waitStatus(page, "took too long");
    }
    await delay(page, 0);
    await add(page, "mug");
    await waitLines(page, rows => rows[0]?.includes('Mug × 1'));
    await delay(page, 150);
    for (let i = 0; i < 2; i++) {
      await add(page, "green-tea");
      await waitStatus(page, "took too long");
    }
    assert.equal(await page.locator('[data-target^="cart.add:"][disabled]').count(), 0, "not disabled by 4 failures in 5");
  },
  // Arch F3 (D-308): the count is per demo for the page load, so leaving and reopening does not reset it.
  async recount(page) {
    await delay(page, 150);
    for (let i = 0; i < 2; i++) {
      await add(page, "mug");
      await waitStatus(page, "took too long");
    }
    await page.getByRole("button", { name: "Gallery", exact: true }).click();
    await open(page);
    await add(page, "mug");
    await waitStatus(page, "three failed steps");
    assert.equal(await page.locator('[data-target^="cart.add:"]:not([disabled])').count(), 0, "two failures, reopen, one failure");
  },
  // A selector names a row for one commit; one queued behind another step is refused when its turn comes.
  async selector(page) {
    await add(page, "mug");
    await waitLines(page, rows => rows[0]?.includes('Mug × 1'));
    await page.locator('.demo ul[data-target="cart.lines"] li button[aria-pressed]').first().click();
    await page.locator('.demo ul[data-target="cart.lines"] li button[aria-pressed="true"]').waitFor(short);
    await add(page, "teapot");
    await waitLines(page, rows => rows.length === 2);
    assert.equal(await page.locator('button[aria-pressed="true"]').count(), 0, "the commit moved the rows");
    await delay(page, 60);
    await page.evaluate(() => {
      document.querySelector('[data-target="cart.add:honey"]').click();
      document.querySelector('.demo ul[data-target="cart.lines"] li button[aria-pressed]').click();
    });
    await waitStatus(page, "out of date");
    await delay(page, 0);
    await wait(page, 150);
    assert.equal(await page.locator('button[aria-pressed="true"]').count(), 0);
  },
  // A reply that arrives after Start over is discarded: no state, no intents.
  async stale(page) {
    // Gate fix: one committed step first, so the Worker is started and the next step is sent, not queued behind its
    // start-up where Start over would drop it. Relaxed watchdog: the step stays in flight well past the Start over click,
    // and the check waits for its reply instead of a fixed time a slow runner could outlast.
    await add(page, "mug");
    await waitLines(page, rows => rows[0]?.includes('Mug × 1'));
    await delay(page, 500);
    const replies = await page.evaluate(() => window.delayedReplies);
    await add(page, "mug");
    await page.getByRole("button", { name: "Start over" }).click();
    await page.waitForFunction(n => window.delayedReplies > n, replies, short);
    await wait(page, 250);
    assert.deepEqual(await lines(page), ["The cart is empty."]);
    assert.notEqual(await focused(page), "cart.lines");
    assert.equal((await counts(page))[1], 0, "reset does not end the Worker");
    await delay(page, 0);
    await add(page, "mug");
    await waitLines(page, rows => rows[0]?.includes('Mug × 1'));
  },
  // The Worker starts when the demo opens and ends when it is left.
  async leave(page) {
    await page.waitForFunction(() => window.stateWorkers === 1, null, short);
    await page.getByRole("button", { name: "Gallery", exact: true }).click();
    await page.waitForFunction(() => window.stateTerminated === 1, null, short);
  },
  // The disable rule outlives leaving and reopening the demo, until the page reloads.
  async reopen(page) {
    await delay(page, 150);
    for (let i = 0; i < 3; i++) {
      await add(page, "mug");
      await waitStatus(page, i < 2 ? "took too long" : "three failed steps");
    }
    await page.getByRole("button", { name: "Gallery", exact: true }).click();
    await open(page);
    assert.equal(await page.locator('[data-target^="cart.add:"]:not([disabled])').count(), 0, "still disabled for this page load");
    assert.match(await status(page), /three failed steps/);
  },
  // A reply focuses only while focus is still in the pane: never over an edit in the editor.
  async focus(page) {
    await add(page, "mug");
    await waitLines(page, rows => rows[0]?.includes('Mug × 1'));
    // Relaxed watchdog: the step stays in flight until the editor has focus, even on a slow runner; a reply that came
    // first would leave nothing to check, and the focus-stealing variant below would pass.
    await delay(page, 500);
    await page.getByRole("button", { name: "Remove one Mug" }).click();
    await page.locator(".cm-content").focus();
    await waitLines(page, rows => rows[0] === 'The cart is empty.');
    await wait(page, 100);
    // The editor lives in a shadow root, so the page's active element is its host.
    assert.equal(await page.evaluate(() => document.activeElement?.className), "editor", "focus stayed in the editor");
  },
};

// Scenarios that need a step in flight but must not time out run with the Stage 1 watchdog default raised from 100 ms to
// 5 s, so a slow runner's own step time plus the injected delay cannot end them. The scenarios that test the watchdog
// itself (and every other one) keep the production 100 ms bytes.
const relaxed = new Set(["steps", "overflow", "selector", "stale", "focus"]);
const relax = source => source.replace(/(constructor\(\w+,\w+,\w+=)100\b/, (_, head) => head + "5000");

// Apply a variant to the shipped Stage 1 code, which D-309 bundles into the SRI-checked controller: the server also
// serves a manifest and bootstrap that pin the variant, so the page loads it. This runs outside the rejection check:
// a variant that no longer matches (or no longer changes the controller) is a broken gate, not a passing one.
// A relaxed scenario's variant is applied on top of the relaxed watchdog, and must still change that controller.
function install(name, variant, mutate) {
  site.state.replace.clear();
  const path = "/" + site.manifest.controller;
  const bytes = site.files.get(path);
  const shipped = bytes.toString();
  const source = relaxed.has(name) ? relax(shipped) : shipped;
  if (relaxed.has(name)) assert.notEqual(source, shipped, "the relaxed watchdog must change the shipped controller");
  else if (!variant) return;
  const broken = Buffer.from(variant ? mutate(source) : source);
  if (variant) assert.notEqual(broken.toString(), source, "the variant must change the shipped controller: " + variant);
  const sri = data => "sha256-" + createHash("sha256").update(data).digest("base64");
  const hex = data => createHash("sha256").update(data).digest("hex");
  const manifest = structuredClone(site.manifest);
  assert.equal(manifest.sha256[path.slice(1)], hex(bytes), "the manifest pins the controller");
  manifest.sha256[path.slice(1)] = hex(broken);
  const manifestBytes = Buffer.from(JSON.stringify(manifest));
  const index = site.files.get("/index.html").toString();
  const pinned = index.replaceAll(sri(bytes), sri(broken)).replaceAll(hex(site.files.get("/manifest.json")), hex(manifestBytes));
  assert.notEqual(pinned, index, "the bootstrap pins the variant: " + (variant ?? "relaxed watchdog"));
  site.state.replace.set(path, broken);
  site.state.replace.set("/manifest.json", manifestBytes);
  site.state.replace.set("/index.html", Buffer.from(pinned));
}

// An error from the scenario itself is tagged, so a variant that only breaks setup (the chunk fails to load, the demo
// never opens) cannot count as the check failing.
async function run(name, file = "cart.velme") {
  // Each attempt clears the installed variant on exit, so the retry puts the same bytes back first.
  const installed = new Map(site.state.replace);
  try {
    return await attempt(name, file);
  } catch (error) {
    // Setup is not what any check tests, so a page that didn't reach Ready on a loaded runner gets one fresh context,
    // while there is time left for it. A scenario failure is never retried.
    if (error.phase !== "setup" || error.name !== "TimeoutError" || deadline - Date.now() < 60_000) throw error;
    console.error(`${name}: setup timed out, retrying once\n${error.message}`);
    for (const [path, bytes] of installed) site.state.replace.set(path, bytes);
    return attempt(name, file);
  }
}

async function attempt(name, file) {
  const context = await browser.newContext();
  let phase = "setup";
  try {
    const page = await visit(context);
    await open(page, file);
    phase = "scenario";
    await scenarios[name](page);
  } catch (error) {
    error.phase = phase;
    throw error;
  } finally {
    await context.close();
    site.state.replace.clear();
  }
}

try {
  // Opening a demo starts its Worker lazily, leaving ends it, and the page is accessible in both demos.
  {
    const context = await browser.newContext();
    const page = await visit(context);
    assert.equal((await counts(page))[0], 0, "no state Worker before a demo opens");
    // One shared binding: its instance and event counters never restart.
    assert(await page.evaluate(async () => (await window.velme.stateHost()) === (await window.velme.stateHost())),
      "stateHost() returns one shared object");
    assert.equal(await card(page, "cart.velme").count(), 1);
    assert.equal(await card(page, "form.velme").count(), 1);
    await open(page);
    assert.equal(await page.getByRole("tab", { name: "Preview", exact: true }).getAttribute("aria-selected"), "true");
    await checkDemoLinks(page, "cart.velme");
    await axe(page, "cart demo");
    await page.getByRole("button", { name: "Gallery", exact: true }).click();
    await open(page, "form.velme");
    await checkDemoLinks(page, "form.velme");
    await page.locator('[data-target="form.field:age"]').fill("abc");
    await page.locator('[data-target="form.field:age"]').press("Enter");
    await page.getByText("age: Enter a whole age from 0 to 150").waitFor(short);
    await page.waitForFunction(() => document.activeElement?.dataset?.target === "form.errors", null, short);
    await page.locator('[data-target="form.field:age"]').fill("42");
    await page.locator('[data-target="form.field:age"]').press("Enter");
    await page.waitForFunction(() => !document.querySelector('[data-target="form.errors"]').textContent.includes("age"), null, short);
    await axe(page, "form demo");
    await context.close();
  }
  for (const name of Object.keys(scenarios)) {
    install(name);
    await run(name);
  }

  // Each check must fail on a variant of the shipped chunk that breaks the rule it names.
  const variants = [
    ["steps", "intents never applied", s => s.replace(/&&(\w+)\.focus\(\)/, "&&$1.blur()")],
    ["focus", "intents steal focus from the editor", s => s.replace(/\(\w+\.contains\(\w+\)\|\|\w+===document\.body\)&&/, "")],
    ["overflow", "unbounded queue", s => s.replace(/(\w+\.queue\.length>=)8\b/, (_, head) => head + "800")],
    ["watchdog", "no watchdog", s => s.replace(/(constructor\(\w+,\w+,\w+=)100\b/, (_, head) => head + "1e7")],
    ["disable", "never disabled", s => s.replace(/(let \w+=\w+>=)3;/, (_, head) => head + "3000;")],
    ["consecutive", "failures never reset by a commit", s => s.replace(/this\.#\w+\.delete\(\w+\.spec\.id\)/, "void 0")],
    // Arch F3: the count reset on every activation (the per-run count it replaced).
    ["recount", "activation resets the failure count", s => {
      const field = /\(this\.(#\w+)\.get\(\w+\.spec\.id\)\?\?0\)\+1/.exec(s)[1];
      return s.replace(/(this\.#\w+=\w+,)(this\.#\w+\(\w+,`demo_activate`)/, (_, head, tail) => head + "this." + field + ".clear()," + tail);
    }],
    // Finding 7 made "queued behind a step" refuse on its own; the variant drops that and the generation check.
    ["selector", "stale selector accepted", s => s.replace(/\w+\.committed===void 0&&\w+\.generation===\w+\.generation&&/, "")
      .replace(/\w+\.behind\|\|/, "")],
    ["leave", "the Worker is not ended on leaving", s => s.replace(/(deactivate\(\)\{this\.#\w+=void 0,)this\.#\w+\.terminate\(\),/, "$1")],
    ["reopen", "activation forgets a disabled demo", s => s.replace(/this\.#\w+\.has\(\w+\.id\)\?this\.#\w+\(\w+\):/, "")],
    ["disable", "send ignores a disabled demo", s => s.replace(/if\(this\.#\w+\.has\(\w+\.spec\.id\)\)return this\.#\w+\(\w+,\w+\.disabled\);/, "")],
    // The lane's own guard and the Stage 0 commit check both discard a stale reply, so the variant removes both.
    ["stale", "stale reply applied",
      s => s.replace(/(=\(\)=>this\.#\w+===\w+)&&\w+\.revision===\w+&&\w+\.generation===\w+/, "$1")
        .replace(/(!?)this\.#\w+\(\w+,`demo_commit`,\w+\)/, (_, no) => no ? "false" : "true")],
  ];
  for (const [name, variant, mutate] of variants) {
    install(name, variant, mutate);
    await assert.rejects(run(name), error => error.phase === "scenario" && ["AssertionError", "TimeoutError"].includes(error.name),
      `the ${name} check must fail inside its scenario on: ${variant}`);
  }
  assert.deepEqual(problems.filter(text => !/Failed to load resource|ERR_FAILED/.test(text)), [], "console errors");
} finally {
  await browser.close();
  site.server.close();
  clearTimeout(watchdog);
}
