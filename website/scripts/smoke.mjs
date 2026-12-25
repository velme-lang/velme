import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { inflate, readProject } from "../../playground/project.ts";
import { playground } from "../src/lib/playground.js";
import { pendingExamples, pendingMessage, programs, release } from "./playground.mjs";
import { createRequire } from "node:module";

const { chromium } = createRequire(new URL("../../tests/browser/package.json", import.meta.url))("playwright-core");
// npm run smoke owns its localhost preview. A supplied port targets an existing preview.
const port = Number(process.argv[2] ?? 0);
const out = process.argv[3];
async function checkGalleryLink(page, source, pending = pendingExamples.includes(source)) {
  const links = page.getByRole("link", { name: "Open in playground", exact: true });
  const message = page.getByText(pendingMessage, { exact: true });
  assert.equal(await links.count(), pending ? 0 : 1);
  assert.equal(await message.count(), pending ? 1 : 0);
  if (pending) {
    assert(await message.isVisible());
    return;
  }
  assert(await links.isVisible());
  const url = new URL(await links.getAttribute("href"), page.url());
  assert.equal(url.origin, playground);
  assert.equal(url.pathname + url.search, "/");
  assert(url.hash.startsWith("#gallery="));
  assert.equal(decodeURIComponent(url.hash.slice("#gallery=".length)), source, "wrong gallery source");
}

async function linkInCommentCannotMaskWrongExample(page) {
  const link = name => `<a href="${playground}/#gallery=examples%2Fprofessional%2F${name}.velme">Open in playground</a>`;
  await page.setContent(`<!-- ${link("pricing")} -->${link("eligibility")}`);
  const source = "examples/professional/pricing.velme";
  await assert.rejects(checkGalleryLink(page, source, false), /wrong gallery source/);
  for (const html of ["<p>Neither</p>", `${link("pricing")}<p>${pendingMessage}</p>`]) {
    await page.setContent(html);
    for (const pending of [true, false]) await assert.rejects(checkGalleryLink(page, source, pending), assert.AssertionError);
  }
}

// D-320 site 404
const missing = "/no/such/page";
const notFound = readFileSync("build/404.html", "utf8");
assert(!existsSync("build/404/index.html"));
assert.match(notFound, /<h1[^>]*>Page not found<\/h1>/);
assert.match(notFound, /<meta name="robots" content="noindex"/);
assert.match(notFound, /href="\/_app\//);
for (const [, url] of notFound.matchAll(/(?:(?:src|href)=|import\()"([^"]+)"/g)) {
  if (!url.startsWith("#")) assert.match(url, /^(?:\/(?!\/)|https:\/\/)/, url);
}

async function checkAssets(page) {
  await page.locator('input[type="search"][data-hydrated]').waitFor();
  assert(await page.evaluate(() => [...document.styleSheets].some(sheet => sheet.href)), page.url());
}

const timer = setTimeout(() => process.exit(124), 120000);
(async () => {
  // Keep the server in this process so a watchdog exit also releases its listening socket.
  const headers = {
    "Content-Security-Policy": readFileSync("build/_headers", "utf8").match(/Content-Security-Policy: (.+)/)[1]
  };
  const server = port ? null : await (await import("vite")).preview({
    configFile: false, build: { outDir: "build" }, appType: "mpa",
    preview: { host: "127.0.0.1", port: 0, headers },
    plugins: [{
      name: "pages-404",
      configurePreviewServer(server) {
        return () => server.middlewares.use((req, res, next) => {
          // Vite has already rewritten matching document paths to their HTML files.
          const path = new URL(req.url, "http://localhost").pathname;
          if (path.endsWith(".html") && existsSync("build" + path)) return next();
          res.writeHead(404, { ...headers, "Content-Type": "text/html; charset=utf-8" });
          res.end(notFound);
        });
      }
    }]
  });
  let browser;
  try {
    browser = await chromium.launch();
    const baseURL = "http://127.0.0.1:" + (server?.httpServer.address().port ?? port);
    const page = await browser.newPage({baseURL});
    const failures = [];
    const missingURL = baseURL + missing;
    page.on("console", m => {
      // Chromium reports the expected document status as a resource error.
      if (m.location().url === missingURL && m.text().startsWith("Failed to load resource: the server responded with a status of 404")) return;
      if (m.type() === "error") failures.push(m.text());
    });
    await page.addInitScript(() => document.addEventListener("securitypolicyviolation",
      e => console.error("CSP violation", e.blockedURI)));
    page.on("pageerror", e => failures.push(e.message));
    page.on("requestfailed", r => failures.push(r.url()));
    page.on("response", r => { if (r.status() >= 400 && !(r.url() === missingURL && r.status() === 404 && r.request().isNavigationRequest())) failures.push(r.url()); });
    await page.route("**/*", route => new URL(route.request().url()).hostname === "127.0.0.1" ? route.continue() : route.abort());
    const guide = ["describe", "goals", "checks", "input-domains", "effects", "secrets", "send", "locks"];
    const paths = ["/", "/install/", "/quickstart/", ...guide.map(topic => "/guide/" + topic + "/"),
      "/playground-source/", "/examples/pricing/", "/examples/eligibility/", "/examples/csv_report/",
      "/reference/builtins/", "/reference/diagnostics/"];
    for (const theme of ["light","dark"]) {
      await page.emulateMedia({colorScheme:theme});
      for (const [i, path] of paths.entries()) {
        const mobile = theme === "light" ? [false, true] : [false];
        for (const narrow of mobile) {
          await page.setViewportSize(narrow ? {width:390,height:844} : {width:1280,height:880});
          assert.equal((await page.goto(path)).status(), 200, path);
          await checkAssets(page);
          assert.equal(await page.locator('a[href^="/404"]').count(), 0, path);
          await page.locator("main h1").waitFor();
          assert(await page.locator("article").innerText().then(t => t.length > 200), path);
          assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), path);
          if (i > 0) {
            const sidebar = page.locator(narrow ? "details nav a" : "aside nav a");
            assert.deepEqual(await sidebar.evaluateAll(links => links.map(a => a.pathname)), paths.slice(1));
            const pager = page.locator(".pager a");
            assert.deepEqual(await pager.evaluateAll(links => links.map(a => a.pathname)),
              [paths[i-1], paths[i+1]].filter(Boolean));
          }
          if (path.startsWith("/examples/")) {
            await checkGalleryLink(page, `examples/professional/${path.split("/")[2]}.velme`);
          }
          if (path === "/quickstart/" || path.startsWith("/guide/")) {
            const md = readFileSync("src/routes" + path + "+page.md", "utf8");
            const snippets = programs(md);
            assert(snippets.length);
            const links = await page.getByRole("link", {name:"Open in playground"}).evaluateAll(ls => ls.map(a => a.href));
            assert.equal(links.length, snippets.length, path);
            for (const [n, link] of links.entries()) {
              const url = new URL(link);
              assert.equal(url.origin, playground);
              assert(url.hash.startsWith("#project="));
              const shared = readProject(await inflate(url.hash.slice(9)));
              assert.equal(shared.release, release);
              assert.equal(shared.source, snippets[n].source);
            }
          }
          if (path.startsWith("/reference/")) {
            const text = await page.locator("article").innerText();
            assert.doesNotMatch(text, /\b(?:D-\d+|R-[A-Z]+-\d+)/);
            if (path.endsWith("builtins/")) {
              const {catalog, effects, modes} = JSON.parse(readFileSync("generated/builtins.json"));
              assert.deepEqual(await page.locator(".signature > code").allTextContents(),
                [...catalog.flatMap(item => item.signatures), ...effects.map(op => op.signature)].map(sig => sig.text));
              // The pure random builtin and the capability granting fresh_seed have distinct targets.
              assert.equal(await page.locator("#random").count(), 1);
              assert.equal(await page.locator("#capability-random").count(), 1);
              assert(text.includes("integer-valued, |n| ≤ 1000"));
              const round = page.locator("section:has(#round) .signature");
              assert.match(await round.first().innerText(), /ties away from zero/);
              assert.doesNotMatch(await round.last().innerText(), /ties away from zero/);
              for (const mode of modes) assert(text.includes('"' + mode + '"'));
            } else {
              const codes = JSON.parse(readFileSync("generated/diagnostics.json"));
              assert.deepEqual(await page.locator("section h2").evaluateAll(rows => rows.map(h => h.id)), codes.map(d => d.code));
              assert(text.includes("Expected {expected}, but got {found}."));
            }
          } else if (path !== "/install/" && path !== "/playground-source/") {
            const keywords = page.locator("pre span[data-highlight]").filter({hasText:"goal"});
            assert(await keywords.evaluateAll(nodes => nodes.some(node =>
              getComputedStyle(node).color !== getComputedStyle(node.closest("pre")).color)), "uncoloured goal on " + path);
          }
          if (out) {
            const name = path.split("/").at(-2) || "home";
            await page.screenshot({path:out+"/"+name+"-"+(narrow ? "mobile" : theme)+".png",fullPage:!path.startsWith("/reference/")});
          }
        }
      }
    }
    await page.setViewportSize({width:390,height:844});
    await page.goto("/guide/goals/");
    // The prerendered input is visible before Svelte attaches the search handler.
    await page.locator('input[type="search"][data-hydrated]').waitFor();
    await page.getByRole("searchbox").fill("goal");
    await page.locator(".results a").first().waitFor();

    // Mobile keyboard regression: Escape on a result and Tab out both uncover Documentation.
    const input = page.getByRole("searchbox");
    const links = page.locator(".results a");
    await input.press("Tab");
    assert(await links.first().evaluate(link => link === document.activeElement));
    await page.keyboard.press("Escape");
    assert.equal(await links.count(), 0);
    assert(await input.evaluate(el => el === document.activeElement));
    await input.fill("Velme");
    await links.first().waitFor();
    if (out) await page.screenshot({ path: out + "/search-mobile.png", fullPage: true });
    await links.last().focus();
    await page.keyboard.press("Tab");
    assert(await page.locator("summary").evaluate(el => el === document.activeElement));
    assert.equal(await links.count(), 0);
    if (out) await page.screenshot({ path: out + "/dismissed-mobile.png", fullPage: true });
    await page.locator("summary").click();
    await page.locator("details a").last().waitFor();
    if (out) await page.screenshot({ path: out + "/navigation-mobile.png", fullPage: true });
    await page.goto("/install/");
    await page.getByRole("link",{name:/Next/}).click();
    await page.waitForURL("**/quickstart/");
    const indexed = await page.evaluate(async () => {
      const engine = await import("/pagefind/pagefind.js");
      const { results } = await engine.search(null);
      return Promise.all(results.map(async hit => (await hit.data()).url));
    });
    for (const path of paths) assert(indexed.includes(path), path + " missing from Pagefind");
    assert(!indexed.some(path => /^\/404(?:\.html|\/|$)/.test(path)), "404 indexed by Pagefind");
    await linkInCommentCannotMaskWrongExample(page);
    for (const [name, width, height] of [["light", 1280, 880], ["mobile", 390, 844], ["dark", 1280, 880]]) {
      await page.emulateMedia({colorScheme: name === "dark" ? "dark" : "light"});
      await page.setViewportSize({width, height});
      const response = await page.goto(missing);
      assert.equal(response.status(), 404);
      assert.equal(await response.text(), notFound);
      await checkAssets(page);
      await page.getByRole("heading", {name: "Page not found"}).waitFor();
      await page.locator('.mascot img[src="/mascot/velme-confused.svg"]').evaluate(img => img.decode());
      assert.equal(await page.locator(".pager").count(), 0);
      const recovery = page.getByRole("navigation", {name: "Start here"});
      assert.deepEqual(await recovery.locator("a").evaluateAll(links => links.map(a => [a.textContent, a.pathname])),
        [["Home", "/"], ["Quickstart", "/quickstart/"], ["Guide", "/guide/goals/"], ["Install", "/install/"]]);
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      if (out) await page.screenshot({path: out + "/404-" + name + ".png", fullPage: true});
      await page.getByRole("link", {name: "Home", exact: true}).click();
      await page.waitForURL(baseURL + "/");
    }
    assert.deepEqual(failures, []);
    console.log("D-320 site 404 passed");
  } finally {
    try { await browser?.close(); }
    finally { await server?.close(); }
  }
})().catch(e=>{console.error(e);process.exitCode=1}).finally(()=>clearTimeout(timer));
