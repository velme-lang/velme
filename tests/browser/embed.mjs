import assert from "node:assert/strict";
import { readFile, copyFile } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "playwright-core";

const deadline = setTimeout(() => { console.error("embedding deadline"); process.exit(1); }, 80_000);
const [dir, stage] = process.argv.slice(2);
const fixture = JSON.parse(await readFile("tests/browser/embed.json", "utf8"));
fixture.cart = JSON.parse(await readFile(join(stage, "state-table.json"), "utf8")).demos.find((d) => d.id === "cart");
const expected = JSON.parse(await readFile("tests/browser/embed-native.json", "utf8"));
const names = fixture.cases.map((test) => test.name).sort();
assert.ok(names.length);
assert.deepEqual(names, Object.keys(expected).sort());
const wasm = await readFile(join(stage, "velme_web_bg.wasm"));
const build = JSON.parse(await readFile(join(stage, "manifest.json"), "utf8")).release_id;
const assets = new Map([["velme_web_bg.wasm", wasm], ["velme_web.js", await readFile(join(stage, "velme_web.js"))]]);
for (const file of ["runtime.mjs", "pure-worker.mjs", "embed-driver.mjs"]) {
  const path = join(file === "embed-driver.mjs" ? "tests/browser" : "crates/velme-web", file);
  await copyFile(path, join(dir, file));
  assets.set(file, await readFile(path));
}
// P9c2 R1 / AC-RUN-67: only invocation timings and the top-level winning cap
// vary. Retain exact numeric tokens even inside user records with timing names.
function project(text) {
  const result = JSON.parse(text, (_, value, context) =>
    typeof value === "number" ? JSON.rawJSON(context.source) : value);
  function invocation(run) {
    delete run.start_us;
    delete run.end_us;
    delete run.duration_us;
    for (const call of run.calls) if (call.run) invocation(call.run);
  }
  if (result.trace) {
    delete result.trace.stopped_by;
    invocation(result.trace.goal);
  }
  return JSON.stringify(result);
}
const sample = '{"trace":{"stopped_by":"cap","goal":{"start_us":0,"calls":[{"run":{"end_us":5,"calls":[]}}],"value":{"start_us":2,"n":9007199254740993}}}}';
assert.equal(project(sample), project(sample.replace("cap", "other").replace(":5", ":9")));
assert.notEqual(project(sample), project(sample.replace(":2", ":1")));
assert.notEqual(project(sample), project(sample.replace("993", "992")));
function compare(host, results) {
  assert.deepEqual(Object.keys(results).sort(), names, host);
  for (const name of names) assert.equal(project(results[name]), project(expected[name]), host + " " + name);
}
const driver = await import(pathToFileURL(join(dir, "embed-driver.mjs")));
compare("Node", await driver.exercise(wasm, build, fixture));
const browser = await chromium.launch({ headless: true });
try {
  const page = await browser.newPage();
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (url.origin !== "http://localhost") return route.abort();
    if (url.pathname === "/") return route.fulfill({ contentType: "text/html", body: "<!doctype html>" });
    const body = assets.get(url.pathname.slice(1));
    if (!body) return route.abort();
    return route.fulfill({ contentType: url.pathname.endsWith("wasm") ? "application/wasm" : "text/javascript", body });
  });
  await page.goto("http://localhost/");
  compare("Chromium", await page.evaluate(async ({ build, fixture }) => {
    const driver = await import("/embed-driver.mjs");
    const wasm = await (await fetch("/velme_web_bg.wasm")).arrayBuffer();
    return driver.exercise(new Uint8Array(wasm), build, fixture);
  }, { build, fixture }));
} finally {
  await browser.close();
}
clearTimeout(deadline);
