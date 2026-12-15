// p7p4a_state_parity, browser side: the production binding drives the role-fixed state Worker of the staged site
// over the native dossier, and the replies are written for the gate to compare byte for byte (D-305).
import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { chromium } from "playwright-core";
import { serve } from "./pages.mjs";

const watchdog = setTimeout(() => { console.error("state parity deadline"); process.exit(1); }, 120_000);
const [dir, scratch] = process.argv.slice(2);
const site = await serve(dir);
try {
  const cases = JSON.parse(await readFile(join(scratch, "state-cases.json"), "utf8"));
  assert(cases.length >= 2000, "state dossier");
  const browser = await chromium.launch({ headless: true });
  try {
    assert.equal(browser.version(), "156.0.8078.4");
    const page = await browser.newPage();
    const problems = [];
    page.on("console", message => { if (message.type() === "error") problems.push(message.text()); });
    page.on("pageerror", error => problems.push(error.message));
    await page.route("**/*", route => new URL(route.request().url()).origin === site.origin
      ? route.continue() : route.abort());
    await page.goto(site.origin);
    await page.waitForFunction(() => document.querySelector("#status").textContent === "Ready");
    const actual = await page.evaluate(async cases => {
      const host = await window.velme.stateHost();
      await host.start();
      const out = [];
      let generation = 0n;
      for (const c of cases) {
        const reply = await host.step(c.demo, c.kind, c.state, c.payload,
          { epoch: "1", revision: "1", generation: (generation++).toString() });
        out.push(reply.status === "ok"
          ? { status: "ok", next_state: reply.nextState, intents: reply.intents }
          : { status: "refused", code: reply.code });
      }
      host.terminate();
      return out;
    }, cases.map(({ demo, kind, state, payload }) => ({ demo, kind, state, payload })));
    assert.deepEqual(problems, [], "console errors or CSP violations");
    await writeFile(join(scratch, "state-actual.json"), JSON.stringify(actual), { flag: "wx" });
  } finally {
    await browser.close();
  }
} finally {
  site.server.close();
  clearTimeout(watchdog);
}
