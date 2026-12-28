import { nativeWorkshop, workshopFixture } from "./workshop-native.mjs";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile, copyFile, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "playwright-core";

const deadline = setTimeout(() => { console.error("embedding deadline"); process.exit(1); }, 170_000);
const [scratch, stage, cli] = process.argv.slice(2);
const fixture = JSON.parse(await readFile("tests/browser/embed.json", "utf8"));
fixture.cart = JSON.parse(await readFile(join(stage, "state-table.json"), "utf8")).demos.find((d) => d.id === "cart");
const expected = JSON.parse(await readFile("tests/browser/embed-native.json", "utf8"));
fixture.domains = JSON.parse(await readFile("tests/browser/embed-domain.json", "utf8"));
fixture.cases.push(...fixture.domains.cases);
Object.assign(expected, JSON.parse(await readFile("tests/browser/embed-domain-native.json", "utf8")));
const names = fixture.cases.flatMap(({ name }) =>
  ["skipped", "effects", "p9d3_r2_f3_invalid_limits", "p9_gate_r7_snapshot_bounds"].includes(name)
    ? [name] : [name, name + "-load"]).sort();
assert.ok(names.length);
assert.deepEqual(names, Object.keys(expected).sort());
fixture.workshop = await workshopFixture();
const workshopBytes = nativeWorkshop(cli);
const wasm = await readFile(join(stage, "velme_web_bg.wasm"));
const build = JSON.parse(await readFile(join(stage, "manifest.json"), "utf8")).release_id;
const assets = new Map([["velme_web_bg.wasm", wasm], ["velme_web.js", await readFile(join(stage, "velme_web.js"))]]);
// P9d2 review finding 2: both hosts consume the release package, including its worker.
for (const file of ["runtime.mjs", "index.mjs", "index.d.mts", "generated.mjs", "generated.d.mts", "package.json", "pure-worker.mjs"]) {
  assets.set(file, await readFile(join(stage, file)));
}
const dir = await mkdtemp(join(scratch, "embed-"));
await writeFile(join(dir, "package.json"), '{"type":"module"}');
await mkdir(join(dir, "node_modules/@velme"), { recursive: true });
await symlink(resolve(stage), join(dir, "node_modules/@velme/runtime"), "junction");
for (const file of ["runtime.mjs", "velme_web.js"]) {
  const url = JSON.stringify(pathToFileURL(join(stage, file)).href);
  await writeFile(join(dir, file), `export * from ${url};` + (file.endsWith(".js") ? `export { default } from ${url};` : ""));
}
await copyFile("tests/browser/embed-driver.mjs", join(dir, "embed-driver.mjs"));
assets.set("embed-driver.mjs", await readFile(join(dir, "embed-driver.mjs")));
await mkdir(join(dir, "workshop"));
for (const [source, file] of [
  ["tests/browser/workshop-driver.mjs", "workshop-driver.mjs"],
  ["examples/workshop/generated/bindings.mjs", "workshop/bindings.mjs"],
]) {
  await copyFile(source, join(dir, file));
  assets.set(file, await readFile(source));
}
fixture.grid = JSON.parse(await readFile("tests/browser/embed-grid.json", "utf8"));
fixture.optional = JSON.parse(await readFile("tests/browser/embed-optional.json", "utf8"));
for (const [name, data, roots] of [
  ["echo", fixture, ["Echo", "Divide"]],
  ["reversed", fixture, ["Divide", "Echo"]],
  ["grid", fixture.grid, ["Grid"]],
  ["domains", fixture.domains, ["Echo", "Choices"]],
  ["optional", fixture.optional, ["Maybe"]],
]) {
  const folder = join(dir, name);
  await mkdir(join(folder, ".velme/artifacts"), { recursive: true });
  await writeFile(join(folder, data.path), data.source);
  await writeFile(join(folder, "velme.lock"), data.lock);
  for (const [id, bytes] of data.artifacts) {
    await writeFile(join(folder, ".velme/artifacts", id.replace(":", "-") + ".json"), bytes);
  }
  await writeFile(join(folder, "policy.json"), JSON.stringify({ roots }));
  execFileSync(cli, ["bindings", data.path, "--policy", "policy.json", "--out", "."],
    { cwd: folder, timeout: 10000 });
  assets.set(name + "/bindings.mjs", await readFile(join(folder, "bindings.mjs")));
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
function compare(host, { workshop, ...results }) {
  assert.equal(workshop.length, workshopBytes.length, host + " workshop case count");
  workshopBytes.forEach((bytes, i) => {
    assert.deepEqual(workshop[i], bytes, host + " workshop canonical bytes, case " + (i + 1));
  });
  assert.deepEqual(Object.keys(results).sort(), names, host);
  for (const name of names) {
    if (name.endsWith("-load") || name === "p9_gate_r7_snapshot_bounds") {
      assert.deepEqual(JSON.parse(results[name]), JSON.parse(expected[name]), host + " " + name);
    } else assert.equal(project(results[name]), project(expected[name]), host + " " + name);
  }
}
async function stagedPackageLoadLocked() {
  const driver = await import(pathToFileURL(join(dir, "embed-driver.mjs")));
  compare("Node staged @velme/runtime loadLocked", await driver.exercise(wasm, build, fixture));
}
try {
  await stagedPackageLoadLocked();
} finally {
  await rm(dir, { recursive: true, force: true });
}
const browser = await chromium.launch({ headless: true });
try {
  const page = await browser.newPage();
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (url.origin !== "http://localhost") return route.abort();
    if (url.pathname === "/") return route.fulfill({ contentType: "text/html", body: '<!doctype html><script type="importmap">{"imports":{"@velme/runtime":"/index.mjs","@velme/runtime/generated":"/generated.mjs"}}</script>'  });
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
