import assert from "node:assert/strict";
import { chromium } from "playwright-core";
import { checkHeaders, parse, probePage, probeWorker, serve } from "./pages.mjs";

const timer = setTimeout(() => { console.error("Pages deadline"); process.exit(1); }, 90_000);
const site = await serve(process.argv[2]);
try {
  const { raw } = site;
  for (const variant of [raw + raw, raw.replace("nosniff", "invalid"), raw.replace("/*", "/"), raw.replace("no-cache", "immutable"),
    raw.replace("connect-src 'none'", "connect-src 'self'"), raw.replace("script-src 'self'", "script-src *"),
    raw.replace("  ! Cache-Control\n", ""), raw.replace("  ! Content-Security-Policy\n", "")]) {
    assert.throws(() => parse(variant, site.files.keys(), site.worker), assert.AssertionError);
  }
  assert.throws(() => parse(raw.repeat(101), site.files.keys(), site.worker), /Pages rule count/);
  assert.throws(() => parse(raw.replace("/*", "/".repeat(2001)), site.files.keys(), site.worker), /Pages rule length/);
  const browser = await chromium.launch({ headless: true });
  try {
    assert.equal(browser.version(), "156.0.8078.4");
    for (const blocked of [false, true]) {
      site.state.unconfined = !blocked;
      const page = await browser.newPage();
      if (blocked) await checkHeaders(page, site);
      else await page.goto(site.origin);
      await probePage(page, site, blocked);
      const classic = !blocked;
      const pending = page.waitForEvent("worker", { predicate: w => w.url() === site.origin + site.worker });
      await page.evaluate(({ path, classic }) => {
        window.probe = new Worker(path, { type: classic ? "classic" : "module" });
      }, { path: site.worker, classic });
      await probeWorker(await pending, site, blocked, classic);
      await page.close();
    }
  } finally {
    await browser.close();
  }
} finally {
  site.server.close();
  clearTimeout(timer);
}
