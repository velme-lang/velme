// The run form (R-WEB-17, AC-WEB-16, D-379) in the shipped site, at 1440 and 390 px.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { deflateRawSync } from "node:zlib";
import { join } from "node:path";
import { chromium } from "playwright-core";
import { serve } from "./pages.mjs";

const watchdog = setTimeout(() => { console.error("form deadline"); process.exit(1); }, 120_000);
const site = await serve(process.argv[2]);
const browser = await chromium.launch();
const errors = [];
const captures = process.env.VELME_CAPTURE;

const longest = "the longest colour name this closed list has to offer anyone at all";
const source = `language: velme/0.4

type Color = Text one of "red", "green", "${longest}"
type Small = Number where value >= 0 and value < 100
type Line:
    sku: Text
    qty: Number
    gift: Text?
type Order:
    id: Number
    lines: List<Line>

goal Main(n: Number, name: Text, ok: Boolean, day: Date, color: Color, memo: Text?, small: Small, order: Order, tags: List<Text>, grid: List<List<Number>>) -> Number:
    plan: "Return n."
    check:
        - result == n
`;
const link = input => "/#project=" + deflateRawSync(JSON.stringify({
  release: site.manifest.release_id, id: "untitled.velme", source, lock: 'version = 1\nlanguage = "0.4"\n', input,
})).toString("base64url");

// Every Check the page sends a Worker, and one reply's signature replaced on request.
function observe() {
  window.checks = 0;
  window.violations = [];
  addEventListener("securitypolicyviolation", e => window.violations.push(e.violatedDirective));
  const Worker = window.Worker;
  window.Worker = class extends Worker {
    postMessage(data, transfers) {
      if (data.op === "check") {
        window.checks++;
        if (window.noSignature) {
          const deliver = this.onmessage;
          this.onmessage = ({ data }) => {
            const copy = { ...data };
            for (const [key, value] of Object.entries(copy)) {
              if (typeof value === "string" && value.includes('"signature"')) {
                copy[key] = JSON.stringify({ ...JSON.parse(value), signature: null });
              }
            }
            deliver.call(this, { data: copy });
          };
        }
      }
      super.postMessage(data, transfers);
    }
  };
}

async function visit(width) {
  const phone = width === 390;
  const context = await browser.newContext({ viewport: { width, height: phone ? 844 : 900 }, locale: "en-US",
    timezoneId: "Pacific/Kiritimati", acceptDownloads: true });
  const page = await context.newPage();
  page.setDefaultTimeout(6000);
  page.on("pageerror", e => errors.push(String(e)));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  await page.addInitScript(observe);
  await page.addInitScript({ path: "tests/browser/node_modules/axe-core/axe.min.js" });
  return { phone, context, page };
}

async function axe(page, label) {
  const violations = await page.evaluate(async () => (await window.axe.run(document, { runOnly: { type: "tag",
    values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] } })).violations.map(v =>
    [v.id, v.nodes.map(n => [n.target, n.failureSummary])]));
  assert.deepEqual(violations, [], label);
  assert.deepEqual(await page.evaluate(() => window.violations), [], label + " CSP");
  assert.deepEqual(errors, [], label);
}

// Nothing on the page is wider than the viewport; a wide table scrolls inside its own region.
async function fits(page, label) {
  assert.deepEqual(await page.evaluate(() => {
    const panel = document.querySelector("#panel");
    return [document.documentElement.scrollWidth <= innerWidth, panel.scrollWidth <= panel.clientWidth];
  }), [true, true], label + " overflows");
}

async function main(width) {
  const { phone, context, page } = await visit(width);
  const shot = async (name, locator) => {
    if (!captures) return;
    if (locator) await locator.scrollIntoViewIfNeeded();
    await page.screenshot({ path: join(captures, `form-${width}-${name}.png`) });
  };
  const tab = name => page.getByRole("tab", { name, exact: true }).click();
  const button = (name, scope = page) => scope.getByRole("button", { name, exact: true });
  const json = page.getByLabel("Input (JSON)");
  const field = (name, scope = page) => scope.getByLabel(name, { exact: true });
  const group = name => page.getByRole("group", { name, exact: true }).first();
  const text = () => json.inputValue();
  const sends = async (expected, label) => assert.equal(await text(), expected, label ?? expected);
  // A file is read after its event, so its result is awaited.
  const arrives = async expected => {
    await page.waitForFunction(expected => document.querySelector("#panel .run-input").value === expected, expected)
      .catch(() => {});
    await sends(expected);
  };
  const checks = () => page.evaluate(() => window.checks);
  const reason = expected => page.locator("#panel .run-form > p").filter({ hasText: expected }).waitFor();
  const status = expected => page.getByRole("status").filter({ hasText: expected }).waitFor();
  const press = async (locator, key) => {
    await locator.focus();
    await page.keyboard.press(key);
  };
  const type = async (locator, value) => {
    await locator.focus();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.press("Delete");
    await page.keyboard.type(value);
  };
  const asJson = async value => {
    await button("JSON").click();
    await json.fill(value);
  };
  const asForm = () => button("Form").click();
  // What a control's refusal says, reached the way assistive technology reaches it.
  const refusal = locator => locator.evaluate(el => {
    const holder = el.closest("[aria-describedby]");
    return [holder?.getAttribute("aria-invalid"), holder && document.getElementById(holder.getAttribute("aria-describedby"))?.textContent];
  });
  const refused = async (locator, pattern) => {
    const [invalid, said] = await refusal(locator);
    assert.equal(invalid, "true", String(pattern));
    assert.match(said, pattern);
  };

  // An opened link checks nothing: the JSON stays, with the way to a form (D-379).
  await page.goto(site.origin + link(""));
  await page.locator(".cm-content").waitFor({ state: "attached" });
  await tab("Run");
  await reason("Check to show the form");
  await page.waitForTimeout(1200);
  assert.equal(await checks(), 0, "a link checks nothing");
  assert(await json.isVisible());
  assert(await button("Form").isDisabled());
  await sends("");

  // Paste a verified body, so that Run reaches the input decoder.
  if (phone) await button("More").click();
  await button("Build").click();
  await button("Paste prompt").click();
  await page.getByLabel("Assistant reply").fill(JSON.stringify({ body: "return n" }));
  await button("Verify reply").click();
  await button("Revert to previous lock").waitFor();
  await page.keyboard.press("ControlOrMeta+Shift+Enter");
  await status("Check finished");
  await tab("Run");
  await field("n").waitFor();
  assert(await json.isHidden(), "the form shows first");
  await sends("", "showing the form writes nothing");
  await shot("empty");

  // Every kind, by keyboard, with the exact text it sends. Values are reached by Tab in source order.
  await button("JSON").focus();
  await page.keyboard.press("Tab");
  assert(await field("n").evaluate(el => el === document.activeElement), "Tab reaches the first field");
  await page.keyboard.type("12345678901234567890.50");
  await sends('{"n": 12345678901234567890.50}');
  await page.keyboard.press("Tab");
  assert(await field("name").evaluate(el => el === document.activeElement));
  await page.keyboard.type("ab");
  await sends('{"n": 12345678901234567890.50, "name": "ab"}');
  const ok = page.getByRole("radiogroup", { name: "ok", exact: true });
  const yes = ok.getByRole("radio", { name: "Yes" });
  assert.equal(await ok.locator("input:checked").count(), 0, "neither preselected");
  await press(yes, "Space");
  await page.keyboard.press("ArrowRight");
  let sent = '{"n": 12345678901234567890.50, "name": "ab", "ok": false';
  await sends(sent + "}");
  await field("day").focus();
  // The same day and month, since the segments' order follows the machine's locale.
  await page.keyboard.type("05052026");
  sent += ', "day": "2026-05-05"';
  await sends(sent + "}");
  assert.deepEqual(await field("color").locator("option").allTextContents(), ["Not set", "red", "green", longest]);
  await field("color").focus();
  await page.keyboard.type("the l");
  sent += `, "color": "${longest}"`;
  await sends(sent + "}");
  await press(field("memo: No value"), "Space");
  await sends(sent + ', "memo": null}');
  assert(await field("memo").isDisabled());
  await page.keyboard.press("Space");
  sent += ', "memo": ""';
  await sends(sent + "}", "an empty Text is not null");
  await type(field("small"), "7");
  sent += ', "small": 7';
  await sends(sent + "}");
  assert.match(await page.locator("#panel").innerText(), /where value >= 0 and value < 100/);

  const order = group("order");
  await type(field("id", order), "4.0");
  sent += ', "order": {"id": 4.0';
  await sends(sent + "}}");
  await press(button("Add row to lines"), "Enter");
  await sends(sent + ', "lines": [{"gift": null}]}}');
  assert(await field("lines row 1 gift: No value").isChecked(), "a new row's optional field starts with no value");
  await type(field("lines row 1 sku"), "a");
  await type(field("lines row 1 qty"), "2");
  sent += ', "lines": [{"gift": null, "sku": "a", "qty": 2}]}';
  await sends(sent + "}");
  await press(button("Add row to tags"), "Enter");
  await type(field("tags row 1"), "x");
  sent += ', "tags": ["x"]';
  await sends(sent + "}");
  await type(field("grid"), "[[1.10]]");
  sent += ', "grid": [[1.10]]';
  await sends(sent + "}");
  await shot("filled");
  await shot("record", order);
  await field("color").scrollIntoViewIfNeeded();
  await shot("select");
  await axe(page, "Form");
  await fits(page, "Form");
  const style = await field("color").evaluate(el => {
    const s = getComputedStyle(el);
    return [s.appearance, s.paddingRight, s.backgroundImage.includes("gradient"), s.backgroundPosition];
  });
  assert.deepEqual(style, ["none", "44px", true, "calc(100% - 22px) 50%, calc(100% - 14px) 50%"]);

  // The same text through the JSON view, and an edit there comes back to the form.
  const full = sent + "}";
  await asJson(full);
  await sends(full);
  await json.fill(full.replace('"ab"', '"cd"'));
  await asForm();
  assert.equal(await field("name").inputValue(), "cd");
  assert.equal(await field("n").inputValue(), "12345678901234567890.50");
  await sends(full.replace('"ab"', '"cd"'), "switching views writes nothing");

  // What the form can't show stays JSON, with the reason and every byte.
  for (const [value, why] of [['{"n": 1', "isn't valid JSON"], ['{"n": 1,  "n": 2}', "`n` appears twice"],
    ['{"extra":1}', "`extra` isn't a parameter of `Main`"], ['{ "n": true }', "`n` isn't a Number"]]) {
    await asJson(value);
    await reason(why);
    assert(await button("Form").isDisabled(), why);
    assert(await json.isVisible(), why);
    await sends(value);
  }
  await shot("unshown");

  // Today is the browser's local date; this zone is a day ahead of UTC for most of the day.
  await json.fill("{}");
  await asForm();
  await press(button("Today for day"), "Enter");
  const local = await page.evaluate(() => [new Date().getFullYear(), new Date().getMonth() + 1, new Date().getDate()]
    .map(n => String(n).padStart(2, "0")).join("-"));
  await sends(`{"day": "${local}"}`);

  // A Text read from a UTF-8 file; other bytes are refused and change nothing.
  const file = (name, bytes) => ({ name, mimeType: "text/plain", buffer: Buffer.from(bytes) });
  await field("Read name from a file").setInputFiles(file("a.txt", "vēlme\nline"));
  await arrives(`{"day": "${local}", "name": "vēlme\\nline"}`);
  await field("Read name from a file").setInputFiles(file("b.txt", [0xc3]));
  await page.getByText(/isn't UTF-8/).waitFor();
  await refused(field("name"), /isn't UTF-8/);
  await sends(`{"day": "${local}", "name": "vēlme\\nline"}`);
  await asJson(`{"day": "${local}", "name": "ok"}`);
  await asForm();
  assert.equal(await field("name").getAttribute("aria-invalid"), null, "the old file's error is gone");
  assert.equal(await page.getByText(/isn't UTF-8/).count(), 0);

  // Finding 2: an unfinished draft of a CRLF Text leaves the input and the field alone.
  await asJson('{"name": "a\\r\\nb"}');
  await asForm();
  const crlf = field("name");
  await crlf.focus();
  await page.keyboard.press("End");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.type("\\");
  await sends('{"name": "a\\r\\nb"}', "an unfinished draft writes nothing");
  assert(await crlf.evaluate(el => el === document.activeElement && el.className === "raw"), "the field keeps the focus");
  await refused(crlf, /isn't a JSON string/);
  await page.keyboard.press("Backspace");
  await page.keyboard.type("c");
  await sends('{"name": "a\\r\\nbc"}');

  // CSV: columns in any order; a wrong set of columns is refused by name and changes nothing.
  await asJson('{"order": {"id": 1}}');
  await asForm();
  await page.getByText("CSV for lines").focus();
  await page.keyboard.press("Enter");
  const paste = page.getByLabel(/^Paste CSV/);
  for (const [csv, why] of [["sku,qty,gift,color", /Unknown column `color`/], ["sku,qty", /Missing column `gift`/],
    ["sku,qty,gift,qty", /Column `qty` appears twice/]]) {
    await paste.fill(csv + "\na,1,b,2");
    await press(button("Use CSV"), "Enter");
    await refused(paste, why);
    await sends('{"order": {"id": 1}}', "a refused CSV changes nothing");
  }
  await shot("csv-refused", paste);
  await fits(page, "CSV refusal");
  await axe(page, "CSV refusal");
  await paste.fill('gift,sku,qty\r\n,"a,b",1.50\r\n"",c,x\r\n');
  await press(button("Use CSV"), "Enter");
  await sends('{"order": {"id": 1, "lines": [{"sku": "a,b", "qty": 1.50, "gift": null}, {"sku": "c", "qty": "x", "gift": ""}]}}');
  assert.equal(await field("lines row 2 qty").inputValue(), "x");
  await field("Open CSV file").setInputFiles(file("l.csv", "\ufeffqty,gift,sku\n3,g,z\n"));
  await arrives('{"order": {"id": 1, "lines": [{"sku": "z", "qty": 3, "gift": "g"}]}}');
  await shot("table", button("Add row to lines"));
  // A cramped column must scroll, not stack a button's letters.
  assert(await button("Remove lines row 1").evaluate(el => el.clientWidth > el.clientHeight), "Remove reads on one line");
  assert(await button("Remove lines row 1").evaluate(el => {
    const region = el.closest(".scroll");
    region.scrollLeft = 0;
    return el.getBoundingClientRect().right <= region.getBoundingClientRect().right;
  }), "Remove shows without scrolling the table");

  // The next file read waits for `releaseFile`, which returns once the page has had its bytes.
  const holdRead = () => page.evaluate(() => {
    const read = Blob.prototype.arrayBuffer;
    Blob.prototype.arrayBuffer = function () {
      return new Promise(resolve => {
        window.releaseFile = () => {
          Blob.prototype.arrayBuffer = read;
          const bytes = read.call(this);
          resolve(bytes);
          return bytes.then(() => new Promise(done => setTimeout(done, 50)));
        };
      });
    };
  });

  // P13 gate finding L1: a Run's check of the same input and source, ended during the read, doesn't drop the file.
  await asJson('{"name": "a"}');
  await asForm();
  await holdRead();
  await field("Read name from a file").setInputFiles(file("c.txt", "late"));
  const checked = await checks();
  await page.keyboard.press("ControlOrMeta+Enter");
  await status("Run · problems found");
  assert.equal(await checks(), checked + 1, "the Run made its own check");
  await page.evaluate(() => window.releaseFile());
  await arrives('{"name": "late"}');
  // An edit made during the read still drops it.
  await holdRead();
  await field("Read name from a file").setInputFiles(file("d.txt", "later"));
  await type(field("name"), "typed");
  await page.evaluate(() => window.releaseFile());
  await sends('{"name": "typed"}', "a later edit is kept");

  await asJson('{"order": {"id": 1}}');
  await asForm();
  await page.getByText("CSV for lines").click();
  await holdRead();
  await field("Open CSV file").setInputFiles(file("l.csv", "sku\n"));
  if (phone) await tab("Code");
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.insertText("\n");
  if (phone) await tab("Run");
  await page.evaluate(() => window.releaseFile());
  await status(/Check/);
  await tab("Run");
  await field("n").waitFor();
  assert.equal(await page.locator(".field-error").count(), 0, "a read the source outran leaves no error");

  // A refused Run shows each diagnostic beside its field and in the results. Text that isn't a number keeps its field.
  await asJson('{"ok": true, "day": "2026-05-05", "color": "red", "memo": null, "small": 500, "order": {"id": 1, "lines": [{"sku": "z"}]}, "tags": [], "grid": []}');
  await asForm();
  await type(field("n"), "abc");
  assert.match(await text(), /"n": "abc"\}$/);
  await page.keyboard.press("ControlOrMeta+Enter");
  await status("Run · problems found");
  await field("n").waitFor();
  assert.equal(await field("n").inputValue(), "abc");
  const results = () => page.locator("#panel .row").allInnerTexts();
  const seen = new Set();
  // Each Run names one input problem at a time; fix it and go on, as a user does.
  for (const [control, path, fix] of [[field("n"), /Number/, () => type(field("n"), "1")],
    [field("name"), /name/, () => type(field("name"), "a")],
    [field("lines row 1 qty"), /qty/, () => type(field("lines row 1 qty"), "1")],
    [field("lines row 1 gift"), /gift/, () => press(field("lines row 1 gift: No value"), "Space")],
    [field("small"), /Small|small/, () => type(field("small"), "5")]]) {
    let [invalid, said] = await refusal(control);
    if (invalid !== "true") {
      await page.keyboard.press("ControlOrMeta+Enter");
      await status("Run · problems found");
      await control.waitFor();
      [invalid, said] = await refusal(control);
    }
    assert.equal(invalid, "true", "beside the field " + path);
    assert.match(said, /VL0902/);
    assert.match(said, path);
    assert((await results()).some(row => row.includes(said.replace("VL0902 ", "").trim())), "also in the results: " + said);
    if (!seen.size) await shot("refused", control);
    seen.add(said);
    await axe(page, "Refused");
    await fix();
    assert.equal(await page.locator(".field-error").count(), 0, "an edit retires the refusal");
  }
  assert.equal(seen.size, 5);
  await page.keyboard.press("ControlOrMeta+Enter");
  await status("Run finished");

  // Source errors, a missing goal, a signature too big and a pending check each keep the JSON and its bytes.
  const kept = await text();
  const edit = async value => {
    if (phone) await tab("Code");
    await page.locator(".cm-content").click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.insertText(value);
    if (phone) await tab("Run");
  };
  const stays = async why => {
    await tab("Run");
    await reason(why);
    assert(await json.isVisible(), why);
    await sends(kept);
  };
  await edit("goal");
  await stays("Checking this revision");
  await status("Check · problems found");
  await stays("The form needs a program without errors.");
  await edit(source.replace("goal Main(", "goal Other("));
  // Its lock no longer holds, and the signature is there all the same.
  await status(/Check/);
  await stays("The program has no goal `Main`.");
  await page.evaluate(() => { window.noSignature = true; });
  await edit(source);
  await status(/Check (finished|· problems)/);
  await stays("too big for a form");
  await page.evaluate(() => { window.noSignature = false; });

  // Importing the download checks nothing.
  if (phone) await button("More").click();
  await button("Share").click();
  const downloading = page.waitForEvent("download");
  await button("Download project (.zip)").click();
  const archive = await readFile(await (await downloading).path());
  await button("Close").click();
  await button("Gallery").click();
  await button("Discard changes").click();
  const before = await checks();
  await page.getByLabel("Import .zip").setInputFiles({ name: "p.zip", mimeType: "application/zip", buffer: archive });
  await page.locator(".cm-content").waitFor({ state: "attached" });
  await tab("Run");
  await reason("Check to show the form");
  await page.waitForTimeout(1200);
  assert.equal(await checks(), before, "an import checks nothing");
  await sends(kept);

  // A link that only names a gallery project checks nothing either.
  const card = site.manifest.gallery.find(item => item.source.endsWith("double_then_add_one.velme"));
  const linked = await context.newPage();
  linked.on("pageerror", e => errors.push(String(e)));
  await linked.addInitScript(observe);
  await linked.goto(site.origin + "/#gallery=" + encodeURIComponent(card.source));
  await linked.locator(".cm-content").waitFor({ state: "attached" });
  await linked.getByRole("tab", { name: "Run", exact: true }).click();
  await linked.getByText("Check to show the form").waitFor();
  await linked.waitForTimeout(1200);
  assert.equal(await linked.evaluate(() => window.checks), 0, "a gallery link checks nothing");
  await linked.close();

  // Selecting a card is all it takes: one check, and the form is there with the pinned values.
  await button("Gallery").click();
  if (await button("Discard changes").isVisible()) await button("Discard changes").click();
  const old = await checks();
  await page.locator(".card", { hasText: "double_then_add_one.velme" }).click();
  await status("Check finished");
  await tab("Run");
  await field("x").waitFor();
  assert.equal(await field("x").inputValue(), "4");
  const pinned = await text();
  assert.deepEqual(JSON.parse(pinned), { x: 4 });
  await page.waitForTimeout(1200);
  await sends(pinned);
  assert.equal(await checks(), old + 1, "one check");
  await shot("card");
  await context.close();
  await lists(width);
}

// Lists of a closed set and of Boolean, the focus after Remove, and an optional Number that holds nothing yet.
async function lists(width) {
  const { phone, context, page } = await visit(width);
  const code = colors => `language: velme/0.4

type Color = Text one of ${colors}

goal Main(tones: List<Color>, flags: List<Boolean>, amount: Number?) -> Number:
    plan: "One."
    check:
        - result == 1
`;
  const project = JSON.stringify({ release: site.manifest.release_id, id: "untitled.velme", source: code('"red", "blue"'),
    lock: 'version = 1\nlanguage = "0.4"\n', input: "{}" });
  await page.goto(site.origin + "/#project=" + deflateRawSync(project).toString("base64url"));
  await page.locator(".cm-content").waitFor({ state: "attached" });
  await page.keyboard.press("ControlOrMeta+Shift+Enter");
  await page.getByRole("status").filter({ hasText: /Check/ }).waitFor();
  await page.getByRole("tab", { name: "Run", exact: true }).click();
  const button = name => page.getByRole("button", { name, exact: true });
  const json = page.getByLabel("Input (JSON)");
  const sends = async expected => assert.equal(await json.inputValue(), expected);
  const focused = locator => locator.evaluate(el => el === document.activeElement);
  const add = button("Add row to tones");
  await add.waitFor();

  // Finding 7: clearing `No value`, then the field, keeps `null` until a value is entered.
  const amount = page.getByLabel("amount", { exact: true });
  const none = page.getByLabel("amount: No value", { exact: true });
  await button("JSON").click();
  await json.fill('{"amount": 4}');
  await button("Form").click();
  await amount.focus();
  await page.keyboard.press("End");
  await page.keyboard.press("Backspace");
  await sends('{"amount": null}');
  assert(await focused(amount) && await amount.isEnabled(), "clearing a value the JSON had keeps the field");
  await button("JSON").click();
  await json.fill('{"amount": null}');
  await button("Form").click();
  await none.focus();
  await page.keyboard.press("Space");
  await sends('{"amount": null}');
  assert(await amount.isEnabled() && !await none.isChecked());
  await amount.focus();
  await page.keyboard.type("5");
  await sends('{"amount": 5}');
  await page.keyboard.press("Backspace");
  await sends('{"amount": null}');
  assert(await focused(amount) && await amount.isEnabled(), "clearing keeps the field");
  await page.keyboard.type("6");
  await sends('{"amount": 6}');

  // Finding 4: Remove hands the focus to the row now in its place, else the one before, else Add row.
  for (const name of ["Add Yes to flags", "Add No to flags", "Add Yes to flags"]) await button(name).click();
  await sends('{"amount": 6, "flags": [true, false, true]}');
  const press = async name => {
    await button(name).focus();
    await page.keyboard.press("Enter");
  };
  await press("Remove flags row 2");
  assert(await focused(button("Remove flags row 2")), "the row now in its place");
  await press("Remove flags row 2");
  assert(await focused(button("Remove flags row 1")), "the row before");
  await press("Remove flags row 1");
  assert(await focused(button("Add Yes to flags")), "Add row");

  // Finding 3: a member the source dropped is not what Add row writes.
  await page.getByLabel("New tones value", { exact: true }).selectOption("red");
  if (phone) await page.getByRole("tab", { name: "Code", exact: true }).click();
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(code('"blue", "green"'));
  await page.getByRole("status").filter({ hasText: "Edited" }).waitFor({ state: "hidden" });
  await page.waitForTimeout(900);
  await page.getByRole("tab", { name: "Run", exact: true }).click();
  await add.waitFor();
  assert.equal(await page.getByLabel("New tones value", { exact: true }).inputValue(), "blue");
  await add.click();
  assert.match(await json.inputValue(), /"tones": \["blue"\]/);
  await axe(page, "Lists");
  await context.close();
}

try {
  for (const width of [1440, 390]) await main(width);
  assert.deepEqual(errors, []);
} finally {
  clearTimeout(watchdog);
  await browser.close();
  await site.close?.();
}
console.log("form checks passed");
process.exit(0);
