import assert from "node:assert/strict";
import { createHash } from "node:crypto";

const digest = bytes => createHash("sha256").update(bytes).digest("hex");

async function bootstrap(browser, site, test) {
  const page = await browser.newPage();
  try {
    await page.addInitScript(() => {
      window.created = 0;
      window.Worker = class extends Worker {
        constructor(...args) {
          window.created++;
          super(...args);
        }
      };
    });
    await test(page);
  } finally {
    site.state.replace.clear();
    await page.close();
  }
}

export async function integrity(browser, site) {
  await bootstrap(browser, site, async page => {
    const path = "/" + site.manifest.controller;
    const errors = [];
    page.on("console", message => {
      if (message.type() === "error") errors.push(message.text());
    });
    site.state.replace.set(path, "window.substituted = true;\n" + site.files.get(path));
    await page.goto(site.origin);
    assert.equal(await page.evaluate(() => window.created), 0, "substituted controller created a Worker");
    assert.equal(await page.evaluate(() => !!window.substituted), false, "substituted controller executed");
    assert(errors.some(text => text.includes(path) && /integrity/i.test(text)), "missing Chromium SRI error");
  });
}

export async function deployment(browser, site) {
  assert.equal(site.manifest.gallery[0].input.x, 4);
  const other = structuredClone(site.manifest);
  other.gallery[0].input.x = 5;
  const changed = JSON.stringify(other, null, 2);
  await bootstrap(browser, site, async page => {
    site.state.replace.set("/manifest.json", changed);
    await page.goto(site.origin);
    await page.waitForFunction(() => document.querySelector("#status").textContent !== "Starting…");
    assert.equal(await page.evaluate(() => window.created), 0, "changed gallery initialized Workers");
    assert.equal(await page.evaluate(() => window.velme.manifest), undefined);
  });

  // A matching bootstrap accepts generation B with the same WASM and controller as A.
  await bootstrap(browser, site, async page => {
    const original = digest(site.files.get("/manifest.json"));
    const html = site.files.get("/index.html").toString();
    assert(html.includes(original));
    site.state.replace.set("/index.html", html.replace(original, digest(changed)));
    site.state.replace.set("/manifest.json", changed);
    const start = site.hits.length;
    await page.goto(site.origin);
    await page.waitForFunction(() => document.querySelector("#status").textContent === "Ready");
    site.state.replace.clear();
    const snapshot = await page.evaluate(() => {
      const copy = window.velme.manifest;
      copy.gallery[0].input.x = 6;
      return window.velme.manifest;
    });
    assert.deepEqual(snapshot, other);
    assert.equal(site.hits.slice(start).filter(path => path === "/manifest.json").length, 1);
  });

  // Keep the independent manifest/controller consistency check behind the byte pin.
  await bootstrap(browser, site, async page => {
    const inconsistent = structuredClone(site.manifest);
    inconsistent.sha256[inconsistent.controller] = "0".repeat(64);
    const bytes = JSON.stringify(inconsistent);
    const html = site.files.get("/index.html").toString();
    site.state.replace.set("/index.html", html.replace(digest(site.files.get("/manifest.json")), digest(bytes)));
    site.state.replace.set("/manifest.json", bytes);
    await page.goto(site.origin);
    await page.waitForFunction(() => document.querySelector("#status").textContent !== "Starting…");
    assert.equal(await page.evaluate(() => window.created), 0, "inconsistent controller digest");
  });
}

export async function routes(browser, site) {
  await bootstrap(browser, site, async page => {
    const error = await page.goto(site.origin + "/missing");
    assert.equal(error.status(), 404);
    assert.equal(await page.locator("body").innerText(), "Not found");
    assert.equal(await page.locator("script, link, iframe, object").count(), 0);
    assert.equal(await page.evaluate(() => window.created), 0);
    for (const path of ["/anything", "/assets/missing.js", "/releases/missing/worker.mjs", "/index.html", "/404.html"]) {
      const result = await page.evaluate(async path => {
        const response = await fetch(path, { signal: AbortSignal.timeout(5000) });
        return { status: response.status, redirected: response.redirected, path: new URL(response.url).pathname,
          headers: Object.fromEntries(response.headers), html: await response.text() };
      }, path);
      const canonical = path.endsWith(".html");
      assert.equal(result.status, canonical ? 200 : 404, path);
      assert.equal(result.redirected, canonical, path);
      assert.equal(result.path, canonical ? (path === "/index.html" ? "/" : "/404") : path);
      for (const [name, value] of Object.entries(site.rules.get("/"))) {
        assert.equal(result.headers[name], value, path + " " + name);
      }
      const file = path === "/index.html" ? "/index.html" : "/404.html";
      assert.equal(result.html, site.files.get(file).toString());
    }
  });
}
