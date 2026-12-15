// P7p4b latency gate (RFC 0008 §7 Q17, D-130 pattern): the production binding steps the seeded dossier of each demo in
// a dedicated headless Chromium, 100 warm-up events then 1,000 measured, and the per-event round trip is summarised by
// nearest-rank percentiles. The gate decides whether the limits are enforced; this script only measures and records.
// It also reports, never enforces, the first step after each of ten fresh starts (D-308: the start's warm-up step
// makes that step warm, so it should sit with the measured ones).
import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";
import { serve } from "./pages.mjs";

const watchdog = setTimeout(() => { console.error("latency deadline"); process.exit(1); }, 150_000);
const [dir, scratch] = process.argv.slice(2);
const site = await serve(dir);
const WARMUP = 100;
const STARTS = 10;

export function nearestRank(sorted, percent) {
  return sorted[Math.max(1, Math.ceil(percent / 100 * sorted.length)) - 1];
}

try {
  const cases = JSON.parse(await readFile(join(scratch, "state-cases.json"), "utf8"));
  const browser = await chromium.launch({ headless: true });
  try {
    const page = await browser.newPage();
    const problems = [];
    page.on("console", message => { if (message.type() === "error") problems.push(message.text()); });
    page.on("pageerror", error => problems.push(error.message));
    await page.route("**/*", route => new URL(route.request().url()).origin === site.origin
      ? route.continue() : route.abort());
    await page.goto(site.origin);
    await page.waitForFunction(() => document.querySelector("#status").textContent === "Ready");
    const demos = {};
    for (const demo of ["cart", "form"]) {
      const own = cases.filter(c => c.demo === demo).map(({ kind, state, payload }) => ({ kind, state, payload }))
        .slice(0, 1000);
      assert.equal(own.length, 1000, demo + " dossier");
      const [times, firsts] = await page.evaluate(async ([demo, own, warmup, starts]) => {
        const host = await window.velme.stateHost();
        const firsts = [];
        for (let i = 0; i < starts; i++) {
          await host.start();
          const c = own[i];
          const start = performance.now();
          await host.step(demo, c.kind, c.state, c.payload, { epoch: "1", revision: "1", generation: "0" });
          firsts.push(performance.now() - start);
        }
        await host.start();
        const out = [];
        let generation = 0n;
        for (const [index, c] of [...own.slice(0, warmup), ...own].entries()) {
          const start = performance.now();
          const reply = await host.step(demo, c.kind, c.state, c.payload,
            { epoch: "1", revision: "1", generation: (generation++).toString() });
          const elapsed = performance.now() - start;
          if (reply.status !== "ok" && reply.status !== "refused") throw Error("reply");
          if (index >= warmup) out.push(elapsed);
        }
        host.terminate();
        return [out, firsts];
      }, [demo, own, WARMUP, STARTS]);
      assert.equal(times.length, 1000);
      const sorted = [...times].sort((a, b) => a - b);
      const ms = value => Math.round(value * 1000) / 1000;
      demos[demo] = {
        warmup: WARMUP, events: sorted.length, p50: ms(nearestRank(sorted, 50)), p95: ms(nearestRank(sorted, 95)),
        p99: ms(nearestRank(sorted, 99)), max: ms(sorted.at(-1)),
        first_after_start: { starts: firsts.length, max: ms(Math.max(...firsts)), enforced: false },
      };
    }
    assert.deepEqual(problems, [], "console errors or CSP violations");
    const report = {
      label: "Stage 1 step latency, per event round trip in ms (nearest rank)",
      chromium: browser.version(),
      // Only what R-WEB-03 asks for: the CPU model, OS family, arch and Chromium; no host-specific release or core count.
      cpu: os.cpus()[0]?.model ?? "unknown", os: os.platform(), arch: os.arch(),
      demos,
    };
    await writeFile(join(scratch, "latency-measure.json"), JSON.stringify(report), { flag: "wx" });
  } finally {
    await browser.close();
  }
} finally {
  site.server.close();
  clearTimeout(watchdog);
}
