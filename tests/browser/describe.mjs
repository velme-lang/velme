// "Describe what you need", the draft's cards and the way to P13's form (R-WEB-20, AC-WEB-20), through the page's
// visible controls only, at 1440 and 390 px.
import assert from "node:assert/strict";
import { join } from "node:path";
import { browser, button, clean, dialog, errors, phone, pool, press, site, unpack, visit } from "./share-lib.mjs";

const watchdog = setTimeout(() => { console.error("describe deadline"); process.exit(1); }, 90_000);
const captures = process.env.VELME_CAPTURE;
const header = "language: velme/0.4\n";

const program = `${header}
type Order:
    qty: Number

goal Double(n: Number) -> Number:
    plan: "Give twice n. name,qty"
    check:
        - result == n + n
    examples:
        - Double(1) == 2
        - Double(4) == 8

goal Main(order: Order) -> Number:
    call:
        d = Double(order.qty)
    plan: "Add one to d. apple,3"
    examples:
        - Main(Order(qty: 3)) == 7
`;
const reply = "Here it is.\n\n```velme\n" + program + "```\n";
const sample = { name: "orders.csv", mimeType: "text/csv", buffer: Buffer.from("name,qty\napple,3\n") };
const words = "Double the quantity of an order and add one.";

const heading = page => page.getByRole("heading", { name: "Describe what you need" });
const described = page => page.getByLabel("What should the program do?");
const excerpt = page => page.getByLabel("Sample excerpt, which you can edit");
const answer = page => page.getByLabel("Assistant reply");
const said = (page, text) => page.getByRole("status").filter({ hasText: text }).first().waitFor();
const card = (page, name) => page.getByRole("article", { name, exact: true });
const draftTitle = page => page.getByRole("heading", { name: "Your draft" });
const editor = page => page.locator(".cm-line").evaluateAll(lines => lines.map(line => line.textContent).join("\n"));
const clipboard = page => page.evaluate(() => window.copied);
const focused = page => page.evaluate(() => document.activeElement.textContent.trim());
const focusedIn = (page, id) => page.evaluate(id => !!document.activeElement.closest(`[data-item="${id}"]`), id);
const capture = async (page, name) => {
  if (!captures) return;
  await page.screenshot({ path: join(captures, `describe-${page.viewportSize().width}-${name}.png`) });
};
// The element at the top of the view, so a screenshot shows it.
const show = locator => locator.evaluate(element => element.scrollIntoView({ block: "start" }));
// Nothing sticks out sideways, and every field is at least 16 px on a phone.
async function fits(page, label) {
  const found = await page.evaluate(() => ({
    wide: [...document.querySelectorAll("main, .draft-view, .gallery")].filter(e => e.scrollWidth > e.clientWidth + 1)
      .map(e => e.className),
    small: innerWidth < 768 ? [...document.querySelectorAll("textarea, input:not([type=file]):not([type=checkbox]):not([type=radio]), select")]
      .filter(e => e.getClientRects().length && parseFloat(getComputedStyle(e).fontSize) < 16).map(e => e.outerHTML.slice(0, 80)) : [],
  }));
  assert.deepEqual(found, { wide: [], small: [] }, label);
}

async function home(width = 1440) {
  const page = await visit("", width);
  await heading(page).waitFor();
  await page.locator(".card").first().waitFor();
  return page;
}
async function prompted(page) {
  await described(page).fill(words);
  await button(page, "Make the prompt").click();
  await answer(page).waitFor();
}
async function opened(width = 1440, program) {
  const page = await home(width);
  if (program) {
    await prompted(page);
    await answer(page).fill("```velme\n" + program + "```\n");
    await button(page, "Make the draft").click();
    await draftTitle(page).waitFor();
    return page;
  }
  await page.getByLabel("Add a sample file (optional)").setInputFiles(sample);
  await excerpt(page).waitFor();
  await prompted(page);
  await answer(page).fill(reply);
  await button(page, "Make the draft").click();
  await draftTitle(page).waitFor();
  return page;
}
const confirm = async (page, name, label = "Confirm") => {
  await button(card(page, name), label).click();
  await card(page, name).getByText("Confirmed", { exact: false }).waitFor();
};
// The edit's own Check has run. One that still waits starts when a build is cancelled, and its status takes the place of
// the cancel's.
const settled = page => page.waitForFunction(() => window.ops.lastIndexOf("check") > window.ops.lastIndexOf("step") &&
  document.querySelector("footer [role=status]").textContent.startsWith("Check finished"));
async function linked(page) {
  await press(page, "Share");
  const link = unpack(new URL(await dialog(page).getByLabel("Project link").inputValue()).hash);
  await button(dialog(page), "Close").click();
  return JSON.stringify(link);
}

// The description, the sample and the disclosure, before anything is copied, and every refusal of the reply.
async function describe(width) {
  const page = await home(width);
  await page.getByLabel("Add a sample file (optional)").setInputFiles(sample);
  await excerpt(page).waitFor();
  assert.equal(await excerpt(page).inputValue(), "name,qty\napple,3\n");
  await page.getByText("This excerpt is the whole file.").waitFor();
  await excerpt(page).fill("name,qty\napple,3\nEDITEDROW,4\n");

  await button(page, "Make the prompt").click();
  await said(page, "Write a description of what you need first.");
  await described(page).fill(words);
  await button(page, "Make the prompt").click();
  await answer(page).waitFor();

  // Everything about the prompt is on the page before the button that copies it is used.
  const body = await page.locator(".describe").innerText();
  assert.match(body, /your description, the sample excerpt above, and fixed instructions/);
  assert.match(body, /This page sends nothing: you paste the prompt into an assistant, whose own terms apply to it\./);
  const bytes = Number(/Prompt size\s+(\d+) B/.exec(body)[1]);
  await page.getByText(`Exact prompt text (${bytes} bytes)`).click();
  const exact = await page.getByRole("region", { name: "Exact prompt text" }).innerText();
  assert.ok(exact.includes(words) && exact.includes("EDITEDROW,4"), "the prompt holds the description and edited excerpt");
  assert.equal(Buffer.byteLength(exact.trimEnd()), Buffer.byteLength((await clipboardAfter()).trimEnd()));
  async function clipboardAfter() {
    await button(page, "Copy prompt").click();
    await page.getByText("Prompt copied").waitFor();
    return clipboard(page);
  }
  assert.ok(bytes > 4000);
  await show(heading(page));
  await capture(page, "describe");
  await fits(page, "describe");
  await clean(page, "describe");

  // An edit retires the prompt and its button. The description stays over a visit to a project.
  await described(page).fill(words + " Please.");
  await button(page, "Copy prompt").waitFor({ state: "detached" });
  await button(page, "Make the prompt").click();
  await button(page, "Copy prompt").waitFor();
  await excerpt(page).fill("name,qty\n");
  await button(page, "Copy prompt").waitFor({ state: "detached" });
  await page.locator(".card", { hasText: "double_then_add_one.velme" }).click();
  await page.locator(".cm-content").waitFor();
  await button(page, "Gallery").click();
  assert.equal(await described(page).inputValue(), words + " Please.");
  assert.equal(await excerpt(page).inputValue(), "name,qty\n");
  await button(page, "Remove the sample").click();
  await excerpt(page).waitFor({ state: "detached" });
  await button(page, "Make the prompt").click();
  await answer(page).waitFor();
  assert.match(await page.locator(".describe").innerText(), /your description, and fixed instructions/);
  assert.deepEqual(await page.evaluate(() => [localStorage.length, sessionStorage.length, location.hash]), [0, 0, ""]);

  // A reply Velme refuses, with its retry prompt; one that declines; and one with a broken character.
  const refused = `${header}\ngoal Main(n: Number) -> Number:\n    plan: "n"\n    examples:\n        - Main(1) == "no"\n`;
  await answer(page).fill(refused);
  await button(page, "Make the draft").click();
  await said(page, "Velme refused the reply.");
  assert.match((await page.locator(".refusals li").allInnerTexts()).join("\n"), /^Line \d+: error VL\d{4}$/);
  assert.equal(await answer(page).inputValue(), refused, "the pasted reply stays");
  await button(page, "Copy retry prompt").click();
  await page.getByText("Prompt copied").last().waitFor();
  assert.match(await clipboard(page), /^Velme refused the program\./);
  await show(page.locator(".refusals"));
  await capture(page, "refused");
  await fits(page, "a refused reply");
  await clean(page, "a refused reply");

  await answer(page).fill("I'm sorry, I can't help with that.");
  await button(page, "Make the draft").click();
  await page.getByText("The assistant may have declined. Its reason is in the chat.").waitFor();
  const listed = await page.locator(".describe").innerText();
  assert.ok(listed.indexOf("may have declined") < listed.indexOf("Copy retry prompt"));
  assert.match(listed, /draft rule no-program/);

  const half = locator => locator.evaluate(element => {
    element.value = "broken \ud800 text";
    element.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await half(answer(page));
  await button(page, "Make the draft").click();
  await said(page, "The text has a broken character. Copy it again.");
  await half(described(page));
  await button(page, "Make the prompt").click();
  await said(page, "The text has a broken character. Copy it again.");
  await clean(page, "a broken character");
  await page.context().close();
}

// A clipboard that refuses: the prompt is in a box to select.
async function refusedCopy() {
  const page = await home();
  await page.evaluate(() => { navigator.clipboard.writeText = async () => { throw Error("no"); }; });
  await prompted(page);
  await button(page, "Copy prompt").click();
  await page.getByText("Clipboard access refused").waitFor();
  const box = page.getByLabel("Selectable prompt");
  assert.ok((await box.inputValue()).includes(words));
  assert.equal(await box.evaluate(box => box === document.activeElement && box.selectionEnd - box.selectionStart === box.value.length), true);
  await clean(page, "a refused copy");
  await page.context().close();
}

// Item by item, with an example corrected and one rejected, then a paste build that ends on the form and runs.
async function confirming(width) {
  const page = await opened(width);
  assert.equal(await focused(page), "Your draft", "a new draft takes the focus");
  await capture(page, "heading");
  assert.equal(await page.getByRole("tab").count(), 0, "the cards take the place of the tabs and pane");
  await page.getByText("A goal is one job for Velme: what goes in, and what should come out. The main goal uses the others as steps.").waitFor();
  await card(page, "Goal Main").getByText("Main goal · Waiting for you").waitFor();
  assert.equal(await page.getByText("Main goal ·").count(), 1, "only the main goal's card");
  if (phone(page)) assert.equal(await page.locator("#code").isVisible(), false);
  const names = await page.getByRole("article").evaluateAll(cards => cards.map(card => card.querySelector("h3").textContent));
  assert.deepEqual(names, ["Goal Double", "Check 1 of Double", "Example 1 of Double", "Example 2 of Double", "Goal Main", "Example 1 of Main"]);
  assert.equal(await page.getByRole("button", { name: /confirm all/i }).count(), 0, "nothing confirms more than one");

  const goal = card(page, "Goal Main");
  const text = await goal.locator(".drafted").innerText();
  for (const part of ["Add one to d. apple,3", "order: Order", "Gives a number", "d: ask Double with n: order’s qty",
    "Type Order: a record with", "qty: a number"]) assert.ok(text.includes(part), part + " in " + text);
  await goal.getByText("Confirm Double first.").waitFor();
  await goal.getByText("It holds, word for word, line 2 of your sample.").waitFor();
  await card(page, "Goal Double").getByText("It repeats the first line of your sample, which may be a header.").waitFor();
  await card(page, "Example 1 of Main").getByText("This is compared with the rest only when the goal is built.").waitFor();
  await card(page, "Check 1 of Double").getByText("the result is n plus n").waitFor();
  await card(page, "Check 1 of Double").getByText("Confirm Double first.").waitFor();
  await show(goal);
  await capture(page, "goal");
  await show(card(page, "Check 1 of Double"));
  await capture(page, "check");

  await button(goal, "Confirm").click();
  await said(page, "Confirm Double first.");
  assert.ok(await focusedIn(page, "g1"), "a refused step leaves the focus on its card");

  await confirm(page, "Goal Double");
  await said(page, "Confirmed Goal Double.");
  assert.ok(await focusedIn(page, "g0"), "the focus stays on the card");
  assert.equal(await focused(page), "Undo");
  await page.getByText("Still to confirm before building: an example of Double.").waitFor();
  await confirm(page, "Check 1 of Double");

  // A value the goal can't take, of an example that waits: the refusal comes with "Yes", beside its input.
  const first = card(page, "Example 1 of Double");
  await button(first, "Change").click();
  await first.getByLabel("n", { exact: true }).fill("many");
  await button(first, "Save change").click();
  await button(first, "Yes").click();
  await first.locator(".field-error").waitFor();
  assert.match(await first.locator(".field", { has: page.getByLabel("n", { exact: true }) }).locator(".field-error").innerText(), /\S/);
  await first.getByText("Waiting for you").waitFor();
  await button(first, "Cancel change").click();
  await button(first, "Return to the drafted values").click();
  await first.getByText("You changed these values.").waitFor({ state: "detached" });

  // One rejected: not in the source, and its card says so.
  await button(first, "Reject").click();
  await first.getByText("Rejected", { exact: true }).waitFor();

  // One corrected, with more digits than a double holds, and back again.
  const second = card(page, "Example 2 of Double");
  assert.match(await second.locator(".drafted").innerText(), /n: 4[\s\S]*Expected answer\s+8/);
  await confirm(page, "Example 2 of Double", "Yes");
  await button(second, "Change").click();
  const long = "12345678901234567890.5";
  await second.getByLabel("n", { exact: true }).fill(long);
  await second.getByLabel("answer", { exact: true }).fill("24691357802469135781");
  await show(second);
  await capture(page, "change");
  await fits(page, "a change");
  await clean(page, "a change");
  await button(second, "Save change").click();
  await second.getByText("You changed these values.").waitFor();
  assert.ok((await editor(page)).includes(`Double(${long}) == 24691357802469135781`), "the source holds every digit");
  await button(second, "Return to the drafted values").click();
  await second.getByText("You changed these values.").waitFor({ state: "detached" });
  assert.ok((await editor(page)).includes("Double(4) == 8"));
  // An answer its check contradicts is kept, and said on its card.
  await button(second, "Change").click();
  await second.getByLabel("n", { exact: true }).fill("5");
  await second.getByLabel("answer", { exact: true }).fill("11");
  await button(second, "Save change").click();
  await second.getByText("VL0506", { exact: false }).waitFor();
  await button(second, "Change").click();
  await second.getByLabel("answer", { exact: true }).fill("10");
  await button(second, "Save change").click();
  await second.getByText("You changed these values.").waitFor();

  await confirm(page, "Goal Main");
  await confirm(page, "Example 1 of Main", "Yes");
  const link = await linked(page);
  assert.ok(link.includes("Double(5) == 10"));
  assert.ok(!link.includes("Double(1)"), "a rejected example is in no link");
  assert.ok(!(await editor(page)).includes("Double(1)"), "nor in the source");

  // Check and Run show the results, and the draft is one button away.
  await press(page, "Check");
  const back = button(page, "Back to the draft");
  await back.waitFor();
  await back.click();
  await draftTitle(page).waitFor();
  assert.equal(await focused(page), "Your draft");
  await button(page, "Show results").click();
  assert.equal(await page.getByRole("tab", { selected: true }).count(), 1);
  await back.click();

  // The paste build of both goals, which ends on the form.
  await button(page.locator(".draft-view"), "Build").click();
  await button(dialog(page), "Paste prompt").click();
  for (const [goal, body] of [["Double", "return n * 2"], ["Main", "return d + 1"]]) {
    await page.locator(".paste-progress", { hasText: goal }).waitFor();
    assert.equal(await page.locator(".draft-view").count(), 0, "the paste panel wins");
    await button(page, "Copy prompt").click();
    await page.getByText("Prompt copied").waitFor();
    await answer(page).fill(JSON.stringify({ body }));
    await button(page, "Verify reply").click();
  }
  await page.getByRole("tab", { name: "Run", exact: true, selected: true }).waitFor();
  await page.getByLabel("qty", { exact: true }).fill("5");
  await button(page, "Run").click();
  await page.locator("#output").waitFor();
  assert.match(await page.locator("#output").innerText(), /= 11$/);
  await capture(page, "form");
  await fits(page, "the form");
  await clean(page, "a verified draft");
  await page.context().close();
}

// The user's typing is kept, the steps are refused, and keeping the program ends the draft.
async function byHand(width) {
  const page = await opened(width);
  await confirm(page, "Goal Double");
  if (phone(page)) {
    await button(page, "Show results").click();
    await page.getByRole("tab", { name: "Code", exact: true }).click();
  }
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.insertText("# mine");
  if (phone(page)) await button(page, "Back to the draft").click();
  await page.getByText("You changed the program yourself.", { exact: false }).waitFor();
  await button(card(page, "Check 1 of Double"), "Confirm").click();
  await said(page, "Undo your change to go on with the draft.");
  await show(page.getByText("You changed the program yourself.", { exact: false }).first());
  await capture(page, "hand-edit");
  await fits(page, "a hand edit");
  await clean(page, "a hand edit");
  const typed = await editor(page);

  await button(page, "Keep my program, drop the draft").click();
  await button(page, "Stay with the draft").click();
  await draftTitle(page).waitFor();
  await button(page, "Keep my program, drop the draft").click();
  await button(page, "Drop the draft").click();
  await draftTitle(page).waitFor({ state: "detached" });
  assert.equal(await editor(page), typed);
  assert.equal(await button(page, "Back to the draft").count(), 0);
  await page.getByRole("tab", { selected: true }).waitFor();
  if (!phone(page)) assert.match(await page.locator("header .title").innerText(), /modified$/);
  await clean(page, "a dropped draft");
  await page.context().close();
}

// One card by keyboard alone.
async function keyboard() {
  const page = await opened();
  await page.keyboard.press("Tab");
  assert.equal(await focused(page), "Show results");
  await page.keyboard.press("Tab");
  while (!await focusedIn(page, "g0")) await page.keyboard.press("Tab");
  // The source's summary comes before the buttons.
  while (await focused(page) !== "Confirm") await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  await card(page, "Goal Double").getByText("Confirmed").waitFor();
  assert.equal(await focused(page), "Undo");
  assert.ok(await focusedIn(page, "g0"));
  await page.keyboard.press("Enter");
  await card(page, "Goal Double").getByText("Waiting for you").waitFor();
  assert.equal(await focused(page), "Confirm");
  await clean(page, "the keyboard");
  // Nothing was confirmed, so without the draft the project is as it was opened.
  await button(page, "Keep my program, drop the draft").click();
  await page.keyboard.press("Enter");
  await draftTitle(page).waitFor({ state: "detached" });
  assert.doesNotMatch(await page.locator("header .title").innerText(), /modified/);
  await page.context().close();
}

const flip = `${header}
type Size = Text one of "a, b", "c"

goal Flip(b: Boolean, s: Size) -> Boolean:
    plan: "Give the opposite of b."
    examples:
        - Flip(true, "c") == false
        - Flip(false, "a, b") == true
`;

// A file with Windows line ends and a character that shows as nothing is shown and sent as it is, also when edited.
async function lineEnds() {
  const page = await home();
  await page.getByLabel("Add a sample file (optional)").setInputFiles({ ...sample,
    buffer: Buffer.from("name,qty\r\napple\u202e,3\r\n") });
  await excerpt(page).waitFor();
  assert.equal(await excerpt(page).inputValue(), "name,qty\napple\u202e,3\n", "the box holds the sample's text");
  await page.getByText("The excerpt holds characters that don't show: \\u202e. They are sent with it.").waitFor();
  await described(page).fill(words);
  const copied = async () => {
    await button(page, "Make the prompt").click();
    await button(page, "Copy prompt").click();
    await page.getByText("Prompt copied").waitFor();
    return clipboard(page);
  };
  assert.ok((await copied()).includes("name,qty\r\napple\u202e,3"), "an excerpt left alone is sent byte for byte");
  await excerpt(page).press("End");
  await excerpt(page).press("x");
  const edited = await copied();
  assert.match(edited, /name,qty\napple\u202e,3/);
  assert.ok(!edited.includes("\\u000d") && !edited.includes("\\u202e"), "no escape became the sample's text");
  assert.match(edited, /carriage return/i, "the line ends are still said");
  await clean(page, "line ends");
  await page.context().close();
}

async function cancelledBeforeReset() {
  const page = await opened(1440, flip);
  const ready = async () => {
    await confirm(page, "Goal Flip");
    await confirm(page, "Example 1 of Flip", "Yes");
    await button(page.locator(".draft-view .build"), "Build").waitFor();
    await settled(page);
  };
  await ready();
  await press(page, "Build");
  await button(dialog(page), "Paste prompt").click();
  await answer(page).waitFor();
  await button(page.locator(".paste-panel"), "Cancel").click();
  const status = page.locator(".draft-view .build p").filter({ hasNotText: "Every goal" });
  await status.filter({ hasText: "Paste cancelled" }).waitFor();
  await press(page, "Reset");
  await button(dialog(page), "Reset project to how it was opened").click();
  await ready();
  assert.deepEqual(await status.allTextContents(), []);
  await clean(page, "cancel before reset");
}

// Two examples of one goal open in Change keep their own controls, keep what is typed and hold back the build.
async function changing(width) {
  const page = await opened(width, flip);
  await page.getByText("A goal is one job for Velme: what goes in, and what should come out.", { exact: true }).waitFor();
  assert.equal(await page.getByText("uses the others as steps").count(), 0, "one goal uses no others");
  await card(page, "Goal Flip").getByText('one of "a, b", "c"').waitFor();
  await confirm(page, "Goal Flip");
  const [first, second] = [card(page, "Example 1 of Flip"), card(page, "Example 2 of Flip")];
  await second.getByText("“a, b”").waitFor();
  await confirm(page, "Example 1 of Flip", "Yes");
  await button(first, "Change").click();
  await button(second, "Change").click();
  const checked = locator => locator.locator("input[type=radio]:checked").evaluateAll(radios => radios.map(radio => radio.value));
  assert.deepEqual([await checked(first), await checked(second)], [["true", "false"], ["false", "true"]],
    "each card has its own choices");
  await second.locator("label", { hasText: /^s$/ }).click();
  assert.ok(await focusedIn(page, "g0.example1"), "a label focuses its own card's control");

  const build = page.locator(".draft-view .build");
  await build.getByText("Example 1 of Flip and Example 2 of Flip have changes that aren't saved.").waitFor();
  assert.equal(await button(build, "Build").count(), 0, "no Build with a change open");
  await first.getByRole("button", { name: "JSON" }).first().click();
  const json = first.getByLabel("Inputs (JSON)");
  const typed = '{"b": true, "s": "c"';
  await json.fill(typed);
  await show(first);
  await capture(page, "two-changes");
  await fits(page, "two changes");
  await clean(page, "two changes");

  // What is typed outlives the view.
  await button(page, "Show results").click();
  await button(page, "Back to the draft").click();
  await first.getByRole("button", { name: "JSON" }).first().click();
  assert.equal(await json.inputValue(), typed);
  for (const [text, message] of [[typed, "This isn't valid JSON."], ['{"b": true}', "Give a value for s."],
    ['{"b": true, "s": "c", "t": 1}', "The goal has no value `t`."]]) {
    await json.fill(text);
    await button(first, "Save change").click();
    await said(page, message);
    await first.locator(".field-error", { hasText: message }).waitFor();
    assert.equal(await json.inputValue(), text);
  }
  assert.deepEqual(errors, []);
  await button(first, "Cancel change").click();
  await button(second, "Cancel change").click();
  await button(build, "Build").waitFor();
  await button(page, "Keep my program, drop the draft").click();
  await button(page, "Drop the draft").click();
  await draftTitle(page).waitFor({ state: "detached" });
  await page.context().close();
}

// A build that fails or is cancelled stays in the draft view and says so there.
async function failing(width) {
  const page = await opened(width, flip);
  await confirm(page, "Goal Flip");
  await confirm(page, "Example 1 of Flip", "Yes");
  await settled(page);
  const build = page.locator(".draft-view .build");
  const paste = async () => {
    await button(build, "Build").click();
    await button(dialog(page), "Paste prompt").click();
    await answer(page).waitFor();
  };
  await paste();
  await button(page.locator(".paste-panel"), "Cancel").click();
  await build.getByText("Paste cancelled").waitFor();
  await paste();
  for (let i = 0; i < 6 && await page.locator(".paste-panel").count(); i++) {
    await answer(page).fill(JSON.stringify({ body: "return b" }));
    await button(page, "Verify reply").click();
    await page.waitForFunction(() => !document.querySelector(".paste-panel") ||
      document.querySelector(".paste-panel textarea:not([readonly])")?.value === "");
  }
  const problem = page.locator(".draft-view .build-problems", { hasText: "VL0403" });
  await problem.waitFor();
  await draftTitle(page).waitFor();
  await show(build);
  await capture(page, "failed-build");
  await fits(page, "a failed build");
  await clean(page, "a failed build");
  await page.context().close();
}

// The first visit's advice is kept from a draft, and not dismissed by it.
async function advice() {
  const page = await opened();
  assert.equal(await page.getByText("Three steps").count(), 0, "no advice over a draft");
  await button(page, "Keep my program, drop the draft").click();
  await button(page, "Drop the draft").click();
  await page.getByText("Three steps").waitFor();
  await page.context().close();
}

// A slow request leaves the focus where the user went, and keeps its Cancel without the cards. A shortcut from a card
// ends on the tab that takes its place.
async function elsewhere() {
  const page = await opened();
  await page.evaluate(() => {
    const { postMessage } = Worker.prototype;
    Worker.prototype.postMessage = function (data, transfers) {
      if (data.op === "draft" && window.lag) return void setTimeout(() => postMessage.call(this, data, transfers), window.lag);
      return postMessage.call(this, data, transfers);
    };
    window.lag = 1500;
  });
  const goal = card(page, "Goal Double");
  await button(goal, "Confirm").click();
  await page.locator(".cm-content").click();
  await goal.getByText("Confirmed", { exact: false }).waitFor();
  // The editor is in a shadow root, so the page's focus is on what holds it.
  assert.equal(await page.evaluate(() => document.activeElement.className), "editor", "the editor keeps the focus");

  await page.evaluate(() => window.lag = 1e6);
  await button(goal, "Undo").click();
  await button(page, "Show results").click();
  await button(page.locator(".results > .drafting"), "Cancel").click();
  await page.locator(".results > .drafting").waitFor({ state: "detached" });
  await page.evaluate(() => window.lag = 0);

  for (const chord of ["ControlOrMeta+Shift+Enter", "ControlOrMeta+Enter"]) {
    await button(page, "Back to the draft").click();
    await button(goal, "Undo").focus();
    await page.keyboard.press(chord);
    await draftTitle(page).waitFor({ state: "detached" });
    await page.waitForFunction(() => document.activeElement.matches("[role=tab][aria-selected=true]"), null, { timeout: 5000 });
  }
  await clean(page, "elsewhere");
  await page.context().close();
}

// A request that never comes back: the seconds, the last ten, and Cancel.
async function cancelling() {
  const page = await home();
  await page.evaluate(() => {
    const { postMessage } = Worker.prototype;
    Worker.prototype.postMessage = function (data, transfers) {
      if (data.op === "draft" && window.draftFault) return void (window.draftFault = "");
      return postMessage.call(this, data, transfers);
    };
    const now = performance.now.bind(performance);
    window.skew = 0;
    performance.now = () => now() + window.skew;
  });
  const cancel = async () => {
    await said(page, "Working…");
    await page.evaluate(() => window.skew = 21_000);
    await page.getByText(/^2\d s · \d+ s remaining$/).waitFor();
    await button(page, "Cancel").click();
    await said(page, "Stopped by you.");
    await page.evaluate(() => window.skew = 0);
  };
  await described(page).fill(words);
  await page.evaluate(() => window.draftFault = "lose");
  await button(page, "Make the prompt").click();
  await cancel();
  await button(page, "Make the prompt").click();
  await answer(page).fill(reply);
  await button(page, "Make the draft").click();
  await draftTitle(page).waitFor();
  await page.evaluate(() => window.draftFault = "lose");
  await button(card(page, "Goal Double"), "Confirm").click();
  await cancel();
  await card(page, "Goal Double").getByText("Waiting for you").waitFor();
  await confirm(page, "Goal Double");
  await clean(page, "a cancel");
  await page.context().close();
}

try {
  await pool(4, [() => confirming(1440), () => confirming(390), () => describe(1440), () => describe(390),
    () => byHand(1440), () => byHand(390), () => changing(1440), () => changing(390), () => failing(1440),
    () => failing(390), keyboard, cancelledBeforeReset, cancelling, refusedCopy, lineEnds, elsewhere, advice]);
  assert.deepEqual(errors, []);
} finally {
  clearTimeout(watchdog);
  await browser.close();
  await site.close?.();
}
console.log("describe checks passed");
process.exit(0);
