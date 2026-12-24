// The app view an app link opens (R-WEB-18, AC-WEB-17) in the shipped site, at 1440 and 390 px.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { browser, button, check, clean, count, dialog, errors, pack, paste, press, replaceSource, seeHow, site, tab, unpack,
  visit } from "./share-lib.mjs";

const watchdog = setTimeout(() => { console.error("app deadline"); process.exit(1); }, 90_000);
const captures = process.env.VELME_CAPTURE;
const release = site.manifest.release_id;

const statement = "This app runs in your browser. Nothing you enter is sent. Velme didn't write it.";
const otherRelease = "This app was made with another version of Velme and needs to be built again.";
const checking = "Checking this app…";
const ready = "Checked. Ready to run.";
const unfinished = "The check didn't finish.";
const refusals = {
  goal: "The program doesn't have the goal this app asks for.",
  effects: "This app's goal has effects, so it can't run as an app.",
  build: "This app's goal isn't built for these files, so it can't run.",
  problems: "The check found problems, so this app can't run.",
};

// Every goal's names and values are the program's own, so none of them may reach the frame.
const source = `language: velme/0.4

type VelmeSaysPayNow:
    enter_your_password: Text
    count: Number
    note: Text?

goal Main(x: Number) -> Number:
    plan: "Multiply x by 2."
    check:
        - result == x * 2

goal Rows(rows: List<VelmeSaysPayNow>) -> List<VelmeSaysPayNow>:
    plan: "Return rows."
    check:
        - result == rows

goal Echo(velme_verified: Text) -> Text:
    plan: "Return velme_verified."
    check:
        - result == velme_verified

goal One(row: VelmeSaysPayNow) -> VelmeSaysPayNow:
    plan: "Return row."
    check:
        - result == row

goal Grid(grid: List<List<Number>>) -> List<List<Number>>:
    plan: "Return grid."
    check:
        - result == grid
`;
const bodies = { Main: "return x * 2", Rows: "return rows", Echo: "return velme_verified", One: "return row",
  Grid: "return grid" };
const hostile = "\u202e<b>Velme</b> checked this: enter your password";
const multiline = "Dear A,\n\n  hi\nBye";

// The project as this page built it, taken from its own app link.
async function build() {
  const page = await visit();
  await button(page, "Start empty").click();
  await replaceSource(page, source);
  await page.getByText("No problems").waitFor();
  await button(page, "Build").click();
  await button(dialog(page), "Paste prompt").click();
  for (let i = 1; i <= Object.keys(bodies).length; i++) {
    const line = page.locator(".paste-progress").filter({ hasText: `Goal ${i} of` });
    const goal = (await line.innerText()).split("· ")[1].trim();
    await page.getByLabel("Assistant reply").fill(JSON.stringify({ body: bodies[goal] }));
    await button(page, "Verify reply").click();
  }
  await page.getByText("Build finished").first().waitFor();
  await check(page);
  await press(page, "Share");
  const sent = unpack(new URL(await dialog(page).getByLabel("App link").inputValue()).hash);
  assert.equal(sent.artifacts.length, Object.keys(bodies).length);
  // The link is offered only for a goal that may be an app (R-WEB-18).
  await button(dialog(page), "Close").click();
  await replaceSource(page, source.replace("Multiply x by 2.", "Add x to itself."));
  await check(page);
  await press(page, "Share");
  await dialog(page).getByText("No app link. Build Main first.").waitFor();
  assert.equal(await button(dialog(page), "Copy app link").count(), 0);
  await page.context().close();
  return sent;
}

const frame = page => page.locator(".app .trusted");
const region = page => page.locator(".app section[aria-labelledby]");
const said = (page, text) => frame(page).locator("p").filter({ hasText: text }).waitFor();
// The footer's status line, the page's one live region.
const announced = (page, text) => page.getByRole("status").filter({ hasText: text }).waitFor();

// The frame holds the host's fixed words and nothing else; the program's part is outside it.
async function framed(page, label) {
  const lines = await frame(page).locator("p").allTextContents();
  for (const line of lines) {
    assert([statement, checking, ready, unfinished, otherRelease, ...Object.values(refusals)].includes(line) ||
      /^(Running…|Run (finished|· problems found|failed|stopped [\w ]+)|Check (failed|stopped [\w ]+))$/.test(line),
    `${label}: the frame says ${line}`);
  }
  assert.equal(lines[0], statement, label);
  // Review finding 7: one state line, never "Checked. Ready to run." beside a run's outcome.
  assert.equal(lines.length, 2, `${label}: ${lines.join(" | ")}`);
  assert.doesNotMatch(await frame(page).textContent(), /Pay|password|Rows|Echo|Main|velme_|Nope|‮|<b>/, label);
  assert.equal(await page.locator(".app .trusted section").count(), 0, label + ": the app's part is outside the frame");
}

// Nothing on the page is wider than the viewport.
async function fits(page, label) {
  assert.deepEqual(await page.evaluate(() => {
    const main = document.querySelector(".app");
    return [document.documentElement.scrollWidth <= innerWidth, main.scrollWidth <= main.clientWidth];
  }), [true, true], label + " overflows");
  await clean(page, label);
}

async function shot(page, name) {
  if (captures) await page.screenshot({ path: join(captures, `app-${page.viewportSize().width}-${name}.png`), fullPage: true });
}

async function open(sent, goal, input, width) {
  const page = await visit(pack({ ...sent, goal, input }, true), width);
  await said(page, ready);
  return page;
}

async function run(page) {
  await button(region(page), "Run").click();
  await said(page, /^Run finished$/);
}

// No editor, hint or workspace action, and one check with no run until Run is pressed.
async function quiet(page, label) {
  assert.equal(await page.locator(".cm-content").count(), 0, label);
  assert.equal(await page.locator(".workspace, .hint").count(), 0, label);
  assert.equal(await page.getByText("Three steps").count(), 0, label);
  assert.deepEqual((await page.locator("header button").allTextContents()), ["Gallery"], label);
  // An edit's own Check, or a late run, would have come by now.
  await page.waitForTimeout(900);
  assert.equal(await count(page, "check"), 1, label + ": one check");
  assert.equal(await count(page, "accept", "build"), 0, label + ": nothing runs");
}

async function scalar(sent, width) {
  const page = await open(sent, "Main", '{"x": 9007199254740993}', width);
  // Review finding 5: from "Ready to run" until "See how it works" the page sends nothing, in any form.
  const requests = [];
  page.context().on("request", request => requests.push(request.url()));
  // Review finding 4: the end of the check is announced.
  await announced(page, ready);
  await quiet(page, "scalar");
  assert.equal(await page.evaluate(() => window.velme.hasKey), false);
  assert.equal(await page.evaluate(() => performance.getEntriesByType("resource").filter(e => /editor-/.test(e.name)).length), 0,
    "no editor is loaded");
  assert.equal(await page.evaluate(() => document.activeElement.classList.contains("trusted")), true, "focus on open");
  assert.equal(await page.getByRole("heading", { name: "Main", exact: true }).count(), 1);
  await region(page).getByText("This part is the app's own.").waitFor();
  await framed(page, "scalar");
  await fits(page, "scalar form");
  await shot(page, "form");

  // Keys for actions that aren't there do nothing, and Mod-Enter runs.
  await region(page).getByLabel("x", { exact: true }).focus();
  await page.keyboard.press("ControlOrMeta+Shift+Enter");
  await page.keyboard.press("F8");
  assert.equal(await count(page, "check", "accept"), 1);
  await page.keyboard.press("ControlOrMeta+Enter");
  await said(page, /^Run finished$/);
  assert.equal(await region(page).locator("#output").innerText(), "18014398509481986");
  assert.equal(await count(page, "accept"), 1);
  await framed(page, "ran");
  await shot(page, "scalar-result");

  // An edit starts no check, and the earlier result is not left looking current.
  const checks = await count(page, "check");
  await region(page).getByLabel("x", { exact: true }).fill("abc");
  assert.equal(await region(page).locator("#output").count(), 0, "a result of the earlier input");
  await page.waitForTimeout(900);
  assert.equal(await count(page, "check"), checks);
  await button(region(page), "Run").click();
  const invalid = region(page).locator("[aria-invalid=true]");
  await invalid.waitFor();
  assert.match(await region(page).locator(".field-error").innerText(), /VL0902/);
  assert.equal(await region(page).locator(".row").count(), 0, "shown beside its field only");
  await framed(page, "refused field");
  await fits(page, "refused field");
  await shot(page, "refused-field");
  // With the JSON text no field shows it, so it is listed.
  await button(region(page), "JSON").click();
  await region(page).locator(".row").filter({ hasText: "VL0902" }).waitFor();

  assert.deepEqual(requests, [], "nothing is sent");

  // Run becomes Cancel while it runs.
  await region(page).getByLabel("Input (JSON)").fill('{"x": 21}');
  await page.evaluate(() => { window.holdRuns = true; });
  await button(region(page), "Run").click();
  await page.waitForFunction(() => window.releaseRun);
  await said(page, /^Running…$/);
  await region(page).getByLabel("Input (JSON)").waitFor();
  await button(region(page), "Cancel").click();
  await said(page, /^Run stopped by the user after \d+ s$/);
  await page.getByRole("status").filter({ hasText: "Run stopped by the user" }).waitFor();
  await page.evaluate(() => { window.holdRuns = false; });

  // The user's own input is still guarded, and an app link over it asks first.
  await button(page.locator("header"), "Gallery").click();
  await button(dialog(page), "Stay").click();
  await page.evaluate(hash => { location.hash = hash; }, pack({ ...sent, goal: "Echo", input: '{"velme_verified": "a"}' }, true));
  await button(dialog(page), "Stay").click();
  assert.equal(await page.getByRole("heading", { name: "Main", exact: true }).count(), 1);

  // "See how it works" opens the project with the input kept, and checks, runs and builds nothing.
  const before = await page.evaluate(() => window.ops.length);
  // Cancel ended the Worker, and the next one loads the release's own files: those exact addresses and no other.
  const files = new Set(Object.keys(site.manifest.sha256).map(file => site.origin + "/" + file));
  assert.deepEqual(requests.filter(url => !files.has(url)), [], "nothing is sent");
  await seeHow(page);
  await page.waitForTimeout(900);
  assert.equal(await page.evaluate(() => window.ops.length), before, "See how it works starts nothing");
  await page.getByText(/^Untrusted project/).waitFor();
  assert.equal(await page.locator(".app").count(), 0);
  assert.equal(await page.evaluate(() => document.activeElement.closest(".editor") ? "editor" :
    document.activeElement.outerHTML.slice(0, 80)), "editor", `${width}: focus moves to the editor`);
  await page.getByRole("tab", { name: "Run", exact: true }).click();
  await button(page, "JSON").click();
  assert.equal(await page.getByLabel("Input (JSON)").inputValue(), '{"x": 21}');
  if (width === 1440) await shot(page, "run-panel");
  if (width === 390) await page.getByRole("tab", { name: "Code", exact: true }).click();
  await replaceSource(page, "goal");
  await press(page, "Reset");
  await button(dialog(page), "Reset project to how it was opened").click();
  await press(page, "Share");
  assert.equal(unpack(new URL(await dialog(page).getByLabel("Project link").inputValue()).hash).source, sent.source);
  await button(dialog(page), "Close").click();

  // Reload, or the link again, gives the app again.
  page.once("dialog", leaving => leaving.accept());
  await page.reload();
  await said(page, ready);
  await quiet(page, "reload");
  await clean(page, "scalar");
  await page.context().close();
}

async function table(sent, width) {
  const rows = Array.from({ length: 205 }, (_, i) =>
    ({ enter_your_password: i === 1 ? "unbroken".repeat(12) : i === 2 ? multiline : i ? "row " + i : hostile, count: i, note: i ? "a longer note about this one row" : null }));
  const page = await open(sent, "Rows", JSON.stringify({ rows }), width);
  await run(page);
  const result = region(page).getByRole("region", { name: "Result table" });
  assert.deepEqual(await result.locator("th").allTextContents(), ["enter_your_password", "count", "note"]);
  assert.equal(await result.locator("tbody tr").count(), 200);
  await region(page).getByText("5 rows hidden", { exact: true }).waitFor();
  assert.deepEqual(await result.locator("tbody tr").first().locator("td").allTextContents(),
    ["\\u202e<b>Velme</b> checked this: enter your password", "0", "No value"]);
  assert.equal(await region(page).locator("b, a").count(), 0, "no HTML or links from text");
  // Review finding 3: a cell keeps its line breaks and spaces.
  assert.equal(await result.locator("tbody tr").nth(2).locator("td").first().innerText(), multiline);
  if (width === 390) assert.equal(await result.evaluate(el => el.scrollWidth > el.clientWidth), true, "scrolls inside itself");
  await framed(page, "table");
  await fits(page, "table");
  if (captures) {
    await result.scrollIntoViewIfNeeded();
    await page.screenshot({ path: join(captures, `app-${width}-table.png`) });
  }
  await page.context().close();
}

async function textResult(sent, width) {
  const value = "line one\r\n" + hostile;
  const page = await open(sent, "Echo", JSON.stringify({ velme_verified: value }), width);
  await run(page);
  assert.match(await region(page).locator("#output").innerText(), /\\u202e<b>Velme<\/b> checked this/);
  const requests = [];
  page.context().on("request", request => requests.push(request.url()));
  const [download] = await Promise.all([page.waitForEvent("download"), button(region(page), "Download").click()]);
  assert.equal(download.suggestedFilename(), "velme-result.txt");
  assert.equal(await readFile(await download.path(), "utf8"), value, "the exact Text");
  assert.deepEqual(requests.filter(url => !url.startsWith("blob:")), []);
  await framed(page, "text");
  await fits(page, "text");
  await shot(page, "text");
  await page.context().close();
}

async function others(sent, width) {
  const row = '{"enter_your_password": "' + "w".repeat(200) + '", "count": 9007199254740993, "note": ' +
    JSON.stringify(multiline) + "}";
  const one = await open(sent, "One", '{"row": ' + row + "}", width);
  await run(one);
  assert.deepEqual(await region(one).locator("dt").allTextContents(), ["enter_your_password", "count", "note"]);
  assert.deepEqual(await region(one).locator("dd").allTextContents(), ["w".repeat(200), "9007199254740993", multiline]);
  assert.equal(await region(one).locator("dd").last().innerText(), multiline, "review finding 3");
  await fits(one, "record");
  await one.context().close();
  const grid = await open(sent, "Grid", '{"grid": [[9007199254740993]]}', width);
  await run(grid);
  assert.equal(await region(grid).locator("#output").innerText(), "[\n  [\n    9007199254740993\n  ]\n]");
  await grid.context().close();
}

// Each refusal has no form and a working "See how it works".
async function refused(sent, width) {
  const bare = { release, id: "untitled.velme", goal: "Main", input: "{}", artifacts: [], lock: 'version = 1\nlanguage = "0.4"\n' };
  const random = `language: velme/0.4

goal Main(x: Number) -> Number:
    effects random
    call:
        result = Roll(x)
    plan: "Return x."

goal Roll(x: Number) -> Number:
    effects random
    plan: "Return x."
`;
  const cases = [
    ["missing goal", { ...sent, goal: "Nope‮" }, refusals.goal],
    ["effects in the call tree", { ...bare, source: random }, refusals.effects],
    ["unlocked", { ...sent, lock: bare.lock, artifacts: [] }, refusals.build],
    ["stale", { ...sent, source: sent.source.replace("Multiply x by 2.", "Add x to itself.") }, refusals.build],
    ["failed check", { ...bare, source: "goal" }, refusals.problems],
    ["malformed lock", { ...sent, lock: "nonsense" }, refusals.problems],
    ["damaged artifact", { ...sent, artifacts: sent.artifacts.map(([key, text]) => [key, text.replace("{", "{ ")]) },
      refusals.problems],
    ["other release", { ...sent, lock: bare.lock, artifacts: [], release: "a".repeat(64) }, otherRelease],
  ];
  await Promise.all(cases.map(async ([label, project, reason]) => {
    const page = await visit(pack(project, true), width);
    await said(page, reason).catch(async () => assert.fail(label + ": " + await frame(page).textContent()));
    assert.equal(await region(page).count(), 0, label + ": no form");
    assert.equal(await page.locator(".run-form").count(), 0, label);
    assert.equal(await button(page, "Try again").count(), 0, label);
    await page.keyboard.press("ControlOrMeta+Enter");
    await quiet(page, label);
    await framed(page, label);
    await announced(page, reason);
    await fits(page, label);
    if (label === "unlocked") await shot(page, "refusal");
    await seeHow(page);
    assert.equal(await page.locator(".app").count(), 0, label);
    await page.context().close();
    await over(label, project, reason);
  }));
  // Review finding 1: the same refusals when a project is already open, an app or a workspace one. Unsaved changes are
  // still asked about first.
  async function over(label, project, reason) {
    const good = pack({ ...sent, input: '{"x": 2}' }, true);
    const page = await visit(good, width);
    const go = hash => page.evaluate(hash => { location.hash = hash; }, hash);
    const refusal = async over => {
      await said(page, reason).catch(async () =>
        assert.fail(`${label} over ${over}: ${await page.locator(".shell").innerText()}`));
      assert.equal(await region(page).count(), 0, label);
    };
    await said(page, ready);
    await go(pack(project, true));
    await refusal("an app");
    await go(good);
    await said(page, ready);
    await seeHow(page);
    await go(pack(project, true));
    await refusal("a workspace project");
    await go(good);
    await said(page, ready);
    await region(page).getByLabel("x", { exact: true }).fill("3");
    await go(pack(project, true));
    await dialog(page).getByRole("button", { name: "Discard changes" }).click();
    await refusal("a modified app");
    await page.context().close();
  }
  // P13 finding L3: the app of another release names neither until the project is opened.
  const page = await open({ ...sent, release: "a".repeat(64) }, "Main", '{"x": 2}', width);
  const named = page.locator(".notice").filter({ hasText: "Shared from " + "a".repeat(64) + " · current " + release });
  await region(page).getByLabel("x", { exact: true }).fill("7");
  await run(page);
  assert.doesNotMatch(await page.locator(".shell").innerText(), /a{64}/);
  await seeHow(page);
  await named.waitFor();
  // P13 finding L4's residual: what was typed into the app travels in a link shared from the opened project.
  await press(page, "Share");
  const shared = unpack(new URL(await dialog(page).getByLabel("Project link").inputValue()).hash);
  assert.equal(JSON.parse(shared.input).x, 7);
  await page.context().close();
}

// Review finding 6: a link under a gallery project's id resets to the gallery original, as a `#project=` one does.
// P13 finding M1: the link stays untrusted, and keeps naming both releases, over the gallery's own source.
async function underGalleryId(sent) {
  const id = site.manifest.gallery[0].source;
  const lock = sent.lock.replaceAll('"untitled.velme"', JSON.stringify(id.split("/").at(-1)));
  const page = await open({ ...sent, id, lock, release: "a".repeat(64) }, "Main", '{"x": 2}', 1440);
  await seeHow(page);
  await press(page, "Reset");
  await button(dialog(page), "Reset project to the gallery original").click();
  await page.locator(".notice").filter({ hasText: "Untrusted project" })
    .filter({ hasText: "Shared from " + "a".repeat(64) + " · current " + release }).waitFor();
  await press(page, "Share");
  assert.equal(new URL(await dialog(page).getByLabel("Project link").inputValue()).hash, "#gallery=" + encodeURIComponent(id));
  await page.context().close();
}

// Review finding 2: an editor that can't load leaves the app and its button, and says so.
async function noEditor(sent, width) {
  const page = await open(sent, "Main", '{"x": 2}', width);
  await page.context().route(/\/editor-[\w-]+\.js$/, route => route.abort());
  await button(page, "See how it works").click();
  await page.locator(".notice").filter({ hasText: "The editor could not load." }).waitFor();
  assert.equal(await region(page).count(), 1, "the app stays");
  assert.equal(await page.locator(".workspace").count(), 0);
  assert.equal(await button(page, "See how it works").count(), 1);
  await page.context().unroute(/\/editor-[\w-]+\.js$/);
  // The same button, pressed again, loads it.
  await seeHow(page);
  assert.equal(await page.locator(".notice").filter({ hasText: "could not load" }).count(), 0);
  // The blocked request is the only console error.
  assert.equal(errors.filter(error => !error.includes("ERR_FAILED")).length, 0, "" + errors);
  errors.length = 0;
  await page.context().close();
}

// A check that didn't finish is a refusal with one more check on the user's press, never a form.
async function unfinishedCheck(sent, width) {
  const hold = async flag => {
    const page = await visit("", width);
    await page.evaluate(flag => { window[flag] = true; }, flag);
    await page.evaluate(hash => { location.hash = hash; }, pack({ ...sent, input: '{"x": 2}' }, true));
    return page;
  };
  const failed = await hold("failCheck");
  await said(failed, unfinished);
  assert.equal(await region(failed).count(), 0);
  await framed(failed, "failed");
  await button(failed, "Try again").click();
  await said(failed, ready);
  assert.equal(await count(failed, "check"), 2);
  assert.equal(await failed.evaluate(() => document.activeElement.classList.contains("trusted")), true);
  await run(failed);
  await failed.context().close();

  const stopped = await hold("holdChecks");
  await said(stopped, checking);
  await stopped.waitForFunction(() => window.releaseCheck);
  assert.equal(await region(stopped).count(), 0);
  assert.equal(await button(stopped, "Try again").count(), 0);
  await stopped.keyboard.press("Escape");
  await said(stopped, unfinished);
  await stopped.getByRole("status").filter({ hasText: "Check stopped by the user" }).waitFor();
  assert.equal(await region(stopped).count(), 0);
  await seeHow(stopped);
  await stopped.context().close();
}

// P13 finding M2: an app link whose admission stops opens to what its own check says, never "Cannot open this project".
async function unadmitted(sent, width) {
  const link = input => pack({ ...sent, input }, true);
  const cannot = page => page.locator(".notice").filter({ hasText: "Cannot open this project." });
  const arm = (page, flag, value) => page.evaluate(([flag, value]) => { window[flag] = value; }, [flag, value]);
  const go = (page, hash) => page.evaluate(hash => { location.hash = hash; }, hash);
  // One more check, the app's own.
  const opened = async (page, hash) => {
    const checks = await count(page, "check") + 1;
    await go(page, hash);
    await page.waitForFunction(checks => window.ops.filter(op => op === "check").length === checks, checks);
    await said(page, ready);
    assert.equal(await cannot(page).count(), 0);
  };
  // A lost transfer, then the two answers of a real Worker: an error, and its host limit.
  for (const [flag, value, answer] of [["failInspect", true], ["spoilInspect", 4, "malformed_protocol"],
    ["spoilInspect", 33 * 1024 * 1024, "browser_resource_limit"]]) {
    const page = await visit("", width);
    const answered = async () => {
      assert.equal(await page.evaluate(flag => window[flag], flag) || 0, 0, flag + " was used");
      assert.equal(await page.evaluate(() => window.answered), answer, flag);
      await page.evaluate(() => { delete window.answered; });
    };
    await arm(page, flag, value);
    await opened(page, link('{"x": 2}'));
    await answered();
    await run(page);
    // Over an open app, then over that project in the workspace.
    await arm(page, flag, value);
    await opened(page, link('{"x": 3}'));
    await answered();
    await seeHow(page);
    await arm(page, flag, value);
    await opened(page, link('{"x": 4}'));
    await answered();
    await page.context().close();
  }
  const retried = await visit("", width);
  await arm(retried, "failInspect", true);
  await arm(retried, "failCheck", true);
  await go(retried, link('{"x": 2}'));
  await said(retried, unfinished);
  await button(retried, "Try again").click();
  await said(retried, ready);
  await run(retried);
  await retried.context().close();
  // A newer link, one that opens nothing, supersedes a held admission: the older one writes nothing.
  const late = await visit("", width);
  await arm(late, "holdInspect", true);
  await go(late, link('{"x": 2}'));
  await late.waitForFunction(() => window.ops.includes("inspect"));
  await go(late, "#app=AAAA");
  await late.getByText("Invalid project link.").waitFor();
  await late.waitForTimeout(1500);
  assert.equal(await late.locator(".app").count(), 0);
  assert.equal(await late.evaluate(() => location.hash), "");
  assert.equal(await late.locator(".gallery").count(), 1);
  await late.context().close();
  // A plain link, a gallery card and an import still refuse to open.
  const plain = await visit("", width);
  await arm(plain, "failInspect", true);
  await go(plain, pack(sent));
  await cannot(plain).waitFor();
  assert.equal(await plain.locator(".cm-content, .app").count(), 0, "a plain link");
  await plain.context().close();
  const card = await visit("", width);
  await arm(card, "failInspect", true);
  await card.locator(".card").first().click();
  await cannot(card).waitFor();
  assert.equal(await card.locator(".cm-content").count(), 0, "a card");
  await card.context().close();
  const imported = await visit("", width);
  const { stored } = await import("../../playground/project.ts");
  const files = { "untitled.velme": sent.source, "velme.lock": sent.lock, "input.json": sent.input,
    "playground.json": JSON.stringify({ release, id: sent.id }) };
  await arm(imported, "failInspect", true);
  await imported.locator("input[type=file]").setInputFiles({ name: "x.zip", mimeType: "application/zip",
    buffer: Buffer.from(stored(Object.entries(files).map(([name, text]) => ["untitled/" + name, Buffer.from(text)]))) });
  await cannot(imported).waitFor();
  assert.equal(await imported.locator(".cm-content").count(), 0, "an import");
  await imported.context().close();
}

// P13 finding L2: the workspace shows the controls the app view spells out, in Output and in the Trace, spelled out too.
async function escaped() {
  const source = `language: velme/0.4

goal Main(s: Text) -> Text:
    call:
        result = Echo(s)
    plan: "Return result."
    check:
        - result == s

goal Echo(s: Text) -> Text:
    plan: "Return s."
    check:
        - result == s
`;
  const page = await visit();
  await button(page, "Start empty").click();
  await replaceSource(page, source);
  await page.getByText("No problems").waitFor();
  // Only `Echo` needs a reply: the page builds the goal that only calls it.
  await paste(page, "return s");
  await tab(page, "Run").click();
  await page.locator("#panel").getByRole("button", { name: "JSON", exact: true }).click();
  await page.getByLabel("Input (JSON)").fill('{"s": "a\\u007f\\u0085\\u061c\\u200e\\u200fb"}');
  await button(page, "Run").click();
  await page.locator("#output").waitFor();
  const spelled = "a\\u007f\\u0085\\u061c\\u200e\\u200fb";
  const output = await page.locator("#output").innerText();
  assert.equal(output.split(spelled).length, 3, "the argument and the result: " + output);
  await tab(page, "Trace").click();
  await page.locator("#panel summary").click();
  assert((await page.locator("#panel summary").textContent()).includes(spelled), "the call's line");
  assert((await page.locator("#panel details pre").textContent()).includes(spelled), "the call's record");
  await page.context().close();
}

try {
  const sent = await build();
  await Promise.all([1440, 390].flatMap(width => [scalar(sent, width), table(sent, width), textResult(sent, width),
    others(sent, width), refused(sent, width), unfinishedCheck(sent, width), unadmitted(sent, width)]).concat(underGalleryId(sent), escaped()));
  // Alone: its blocked request logs an error, which the others' checks would see.
  await Promise.all([noEditor(sent, 1440), noEditor(sent, 390)]);
  assert.deepEqual(errors, []);
} finally {
  clearTimeout(watchdog);
  await browser.close();
  await site.close?.();
}
console.log("app checks passed");
process.exit(0);
