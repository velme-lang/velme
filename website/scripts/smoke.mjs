import assert from "node:assert/strict";
import { createRequire } from "node:module";

const { chromium } = createRequire(new URL("../../tests/browser/package.json", import.meta.url))("playwright-core");
// npm run smoke -- <local preview port> [screenshot directory]
const out = process.argv[3];
const timer = setTimeout(() => process.exit(124), 120000);
(async () => {
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage({baseURL: "http://127.0.0.1:" + Number(process.argv[2])});
    const failures = [];
    page.on("console", m => { if (m.type() === "error") failures.push(m.text()); });
    page.on("pageerror", e => failures.push(e.message));
    page.on("requestfailed", r => failures.push(r.url()));
    page.on("response", r => { if (r.status() >= 400) failures.push(r.url()); });
    await page.route("**/*", route => new URL(route.request().url()).hostname === "127.0.0.1" ? route.continue() : route.abort());
    for (const theme of ["light","dark"]) {
      await page.emulateMedia({colorScheme:theme});
      for (const path of ["/","/install/","/quickstart/"]) {
        await page.goto(path);
        await page.locator("main h1").waitFor();
        if (path !== "/install/") {
          assert(await page.locator("pre span[style*=color]").filter({hasText:"goal"}).count());
        }
        if (out) await page.screenshot({path:out+"/"+(path.split("/")[1] || "home")+"-"+theme+".png",fullPage:true});
      }
    }
    await page.setViewportSize({width:390,height:844});
    if (out) await page.screenshot({path:out+"/quickstart-mobile.png",fullPage:true});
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
    await page.goto("/install/");
    await page.getByRole("link",{name:/Next/}).click();
    await page.waitForURL("**/quickstart/");
    assert.deepEqual(failures, []);
  } finally { await browser.close(); }
})().catch(e=>{console.error(e);process.exitCode=1}).finally(()=>clearTimeout(timer));
