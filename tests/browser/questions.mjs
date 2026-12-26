// What the page does after a build of a draft (R-WEB-22, AC-WEB-22): weak-check notices, "Is this answer right?", the
// steps of a run and what a false check offers, through the page's visible controls only, at 1440 and 390 px. The
// assistant is a paste of fixed bodies.
import assert from "node:assert/strict";
import { join } from "node:path";
import { browser, button, clean, dialog, errors, phone, pool, press, replaceSource, run, site, tab, unpack,
  visit } from "./share-lib.mjs";

const watchdog = setTimeout(() => { console.error("questions deadline"); process.exit(1); }, 90_000);
const captures = process.env.VELME_CAPTURE;
const header = "language: velme/0.4\n";

// Main's own branches come first, then the one of Fee that no example takes. One check of Fee tests nothing.
const fees = `${header}
goal Fee(weight: Number) -> Number:
    plan: "Give 5, and 9 when weight is over 10."
    check:
        - result > 0
        - result < 100 and (if weight > 10 and weight < 5 then result == 1)
    examples:
        - Fee(2) == 5

goal Main(total: Number, weight: Number) -> Number:
    call:
        fee = Fee(weight)
    plan: "Add fee to total. A total over 100 has no fee, and one under 0 is 0."
    examples:
        - Main(20, 2) == 25
`;
const feeBodies = { Fee: "if weight > 10:\n    return 9\nreturn 5",
  Main: "if total > 100:\n    return total\nif total < 0:\n    return 0\nreturn total + fee" };

// Every branch is Fee's, so each question has a step to correct.
const scale = `${header}
goal Fee(weight: Number) -> Number:
    plan: "Give a fee for the weight."
    examples:
        - Fee(2) == 5

goal Main(total: Number, weight: Number) -> Number:
    call:
        fee = Fee(weight)
    plan: "Add fee to total."
    examples:
        - Main(20, 2) == 25
`;
const scaled = (below = 0) => ({
  Fee: `if weight > 50:\n    return 20\nif weight > 10:\n    return 9\nif weight < 0:\n    return ${below}\nreturn 5`,
  Main: "return total + fee" });

// The last check is false for a number under 0, and the first is rejected, so the places in the source and draft differ.
const checked = `${header}
goal Main(n: Number) -> Number:
    plan: "Give n plus 1."
    check:
        - if n > 5 then result == n
        - result > n
        - result > 0
    examples:
        - Main(1) == 2
`;

const answer = page => page.getByLabel("Assistant reply");
const card = (page, name) => page.getByRole("article", { name, exact: true });
const draftTitle = page => page.getByRole("heading", { name: "Your draft" });
const asked = page => page.locator(".questions");
const said = (page, text) => page.getByRole("status").filter({ hasText: text }).first().waitFor();
const editor = page => page.locator(".cm-line").evaluateAll(lines => lines.map(line => line.textContent).join("\n"));
const focused = page => page.evaluate(() => document.activeElement === document.body ? "nothing" : document.activeElement.textContent.trim());
const capture = async (page, name, at) => {
  if (at) await at.evaluate(element => element.scrollIntoView({ block: "start" }));
  if (captures) await page.screenshot({ path: join(captures, `questions-${page.viewportSize().width}-${name}.png`) });
};
// Nothing sticks out sideways, and every field is at least 16 px on a phone.
async function fits(page, label) {
  const found = await page.evaluate(() => ({
    wide: [...document.querySelectorAll("main, #panel, .draft-view, .paste-panel, .questions, .failed")]
      .filter(e => e.scrollWidth > e.clientWidth + 1).map(e => e.className || e.id),
    small: innerWidth < 768 ? [...document.querySelectorAll("textarea, input:not([type=file]):not([type=checkbox]):not([type=radio]), select")]
      .filter(e => e.getClientRects().length && parseFloat(getComputedStyle(e).fontSize) < 16).map(e => e.outerHTML.slice(0, 80)) : [],
  }));
  assert.deepEqual(found, { wide: [], small: [] }, label);
  await clean(page, label);
}

// A draft with each item confirmed by its own button, but those in `rejected`. Nothing is pressed on those in `waiting`.
async function opened(width, program, rejected = [], waiting = []) {
  const page = await visit("", width);
  // Whether a prompt was ever shown, and every text of a status line.
  await page.evaluate(() => {
    window.prompts = 0;
    window.lines = [];
    new MutationObserver(records => {
      if (document.querySelector(".paste-steps") && document.querySelector(".paste-panel")) window.prompts++;
      for (const { target } of records) {
        const line = (target.nodeType === 3 ? target.parentElement : target)?.closest?.("[role=status]");
        const text = line?.textContent.trim();
        if (text && text !== window.lines.at(-1)) window.lines.push(text);
      }
    }).observe(document.body, { childList: true, subtree: true, characterData: true });
  });
  await page.getByLabel("What should the program do?").fill("A fee.");
  await button(page, "Make the prompt").click();
  await answer(page).fill("```velme\n" + program + "```\n");
  await button(page, "Make the draft").click();
  await draftTitle(page).waitFor();
  for (const item of await page.getByRole("article").all()) {
    const name = await item.locator("h3").innerText();
    if (waiting.includes(name)) continue;
    await item.getByRole("button", { name: rejected.includes(name) ? "Reject" : /^(Confirm|Yes)$/ }).click();
    await item.getByText(rejected.includes(name) ? "Rejected" : "Confirmed", { exact: false }).waitFor();
  }
  await page.getByRole("status").filter({ hasText: "Check finished" }).waitFor();
  return page;
}
const reply = async (page, body) => {
  await answer(page).fill(JSON.stringify({ body }));
  await button(page, "Verify reply").click();
};
async function replies(page, bodies) {
  for (const [goal, body] of Object.entries(bodies)) {
    await page.locator(".paste-progress", { hasText: goal }).waitFor();
    await reply(page, body);
  }
  await page.locator(".paste-panel").waitFor({ state: "detached" });
}
async function build(page, bodies) {
  await button(page.locator(".draft-view .build"), "Build").click();
  await button(dialog(page), "Paste prompt").click();
  if (bodies) await replies(page, bodies);
}
// Counts the requests for questions in `sought`. While `hold` is set they wait for `releaseQuestions`.
const watchSearch = page => page.evaluate(() => {
  const { postMessage } = Worker.prototype;
  window.sought = 0;
  Worker.prototype.postMessage = function (data, transfers) {
    if (data.op === "inspect" && new TextDecoder().decode(data.frame.slice(4, 2000)).includes('"questions":')) {
      window.sought++;
      if (window.hold) return void (window.releaseQuestions = () => postMessage.call(this, data, transfers));
    }
    return postMessage.call(this, data, transfers);
  };
});
const question = (page, label) => asked(page).getByText(label, { exact: false }).waitFor();

// Three questions: two answers are right, one isn't known. Saving them ends verified with no prompt and no paste.
async function rightAnswers(width) {
  const page = await opened(width, fees);
  await build(page, feeBodies);
  await tab(page, "Run").and(page.locator("[aria-selected=true]")).waitFor();
  await question(page, "Question 1 of 3");
  await said(page, "Velme has 3 questions about your program.");
  assert.equal(await focused(page), "Run", "the questions take no focus");

  // The weak check in the draft's words, only the part that tested nothing, and its goal.
  const weak = page.locator("#panel .weak");
  assert.equal((await weak.innerText()).replaceAll(/\s+/g, " "), "Fee: if (weight is more than 10 and weight is less than 5), " +
    "then (the result is 1) The “if” in it was never true.");
  assert.equal(await weak.locator("li").count(), 1);
  const text = await asked(page).innerText();
  assert.match(text, /total: 101\s+weight: 2\s+The program answered\s+101/, "the main goal's inputs and its answer");
  await capture(page, "question", page.locator("#panel"));
  await fits(page, "a question");

  // The program and its form stay usable, and the questions stay.
  await page.locator("#panel .run-form").getByLabel("total", { exact: true }).fill("30");
  await page.locator("#panel .run-form").getByLabel("weight", { exact: true }).fill("2");
  await run(page, "Main(30, 2) = 35");
  await button(asked(page), "Yes").click();
  await question(page, "Question 2 of 3");
  await said(page, "You said yes.");
  assert.equal(await focused(page), "Is this answer right?", "the focus goes to the next question");
  assert.match(await asked(page).innerText(), /total: -20/);
  assert.ok(!(await editor(page)).includes("101"), "an answer waits outside the program");

  // Another tab and back keeps what was answered.
  await tab(page, "Lock").click();
  await page.locator("#panel .weak").waitFor();
  await capture(page, "weak-lock", page.locator("#panel"));
  await fits(page, "the lock panel");
  await tab(page, "Run").click();
  await question(page, "Question 2 of 3");
  await button(asked(page), "Not sure").click();
  await question(page, "Question 3 of 3");
  assert.match(await asked(page).innerText(), /weight: 100\s+The program answered\s+29/);
  await button(asked(page), "Yes").click();
  await asked(page).getByText("You said 2 answers are right.", { exact: false }).waitFor();
  await asked(page).getByText("Nothing needs to be pasted.", { exact: false }).waitFor();
  await said(page, "That was the last question.");
  assert.equal(await focused(page), "Save your answers");
  await capture(page, "save", page.locator("#panel"));
  await fits(page, "saving");

  await page.evaluate(() => { window.prompts = 0; window.lines = []; });
  await button(asked(page), "Save my answers").click();
  await page.waitForFunction(() => window.lines.some(line => line.startsWith("Build finished")));
  await tab(page, "Run").and(page.locator("[aria-selected=true]")).waitFor();
  assert.equal(await page.evaluate(() => window.prompts), 0, "no prompt was shown");
  assert.equal(await dialog(page).count(), 0);
  await page.waitForFunction(() => document.activeElement.id === "tab-Run");
  const source = await editor(page);
  assert.match(source, /- Main\(20, 2\) == 25\s+- Main\(101, 2\) == 101\s+- Main\(20, 100\) == 29/);
  assert.ok(!source.includes("-20"), "a skipped question adds nothing");
  await run(page, "Main(30, 2) = 35");
  assert.equal(await asked(page).locator("h2").count(), 0, "three questions in all");
  assert.equal(await page.evaluate(() => window.lines.filter(line => line.startsWith("Build finished")).length), 1, "said once");

  // Their cards, and Remove. Without the main goal's example the added ones are gone with their goal.
  await button(page, "Back to the draft").click();
  const added = card(page, "Example 1 you added to Main");
  await added.getByText("You added this").waitFor();
  assert.deepEqual(await added.getByRole("button").allInnerTexts(), ["Remove"]);
  await capture(page, "added", added);
  await fits(page, "an added example");
  await button(added, "Remove").click();
  await said(page, "Removed Example 1 you added to Main.");
  await card(page, "Example 2 you added to Main").waitFor({ state: "detached" });
  assert.notEqual(await focused(page), "nothing");
  assert.ok(!(await editor(page)).includes("101"));
  await button(card(page, "Goal Main"), "Undo").click();
  await card(page, "Example 1 you added to Main").waitFor({ state: "detached" });
  await clean(page, "removed");
  await page.context().close();
}

// A corrected answer and a corrected step rebuild both goals, and the program is asked about again, three times in all.
// Main needs a new reply only when its own code can't give the corrected answer with the new Fee (D-386).
async function correcting(width) {
  const right = width === 390 ? 30 : 31;
  const page = await opened(width, scale);
  await watchSearch(page);
  await build(page, scaled());
  const repeat = async () => {
    await press(page, "Build");
    await button(dialog(page), "Paste prompt").click();
    await page.getByText("Build finished").first().waitFor();
  };
  await question(page, "Question 1 of 3");
  assert.match(await asked(page).innerText(), /weight: -2\s+The program answered\s+20/);
  await button(asked(page), "No, correct it").click();
  const box = asked(page).getByLabel("answer", { exact: true });
  await page.waitForFunction(() => document.activeElement.closest(".questions .changes"));
  assert.equal(await box.inputValue(), "20");
  await button(asked(page), "Save this answer").click();
  await asked(page).locator(".field-error", { hasText: "This is the answer the program gave." }).waitFor();
  await box.fill("many");
  await button(asked(page), "Save this answer").click();
  await asked(page).locator(".field-error", { hasNotText: "the program gave" }).waitFor();
  assert.match(await asked(page).locator(".field-error").innerText(), /\S/, "a refused value says why beside it");
  await box.fill(String(right));
  if (phone(page)) {
    await repeat();
    assert.equal(await box.inputValue(), String(right));
    assert.equal(await page.evaluate(() => window.sought), 1);
  }
  await capture(page, "correct", page.locator("#panel"));
  await fits(page, "a correction");
  await button(asked(page), "Save this answer").click();

  await asked(page).getByRole("heading", { name: "Is one of these wrong?" }).waitFor();
  assert.equal(await focused(page), "Is one of these wrong?");
  if (!phone(page)) {
    await repeat();
    assert.match(await asked(page).innerText(), /Is one of these wrong/);
    assert.equal(await page.evaluate(() => window.sought), 1);
  }
  await button(asked(page), "None of these").waitFor();
  assert.match(await asked(page).locator("li").first().innerText(), /Fee\s+Inputs\s+weight: -2\s+It answered\s+0/);
  await capture(page, "steps", page.locator("#panel"));
  await fits(page, "the steps");
  await button(asked(page), "Correct it, step 1").click();
  await asked(page).getByLabel("answer", { exact: true }).fill("10");
  await button(asked(page), "Save this answer").click();
  await asked(page).getByText("Your answer", { exact: true }).waitFor();
  assert.equal(await focused(page), "Save and build again");
  await button(asked(page), "Save and build again").click();

  // Both goals want a new reply. The panel took the focus of the button that is gone.
  await page.locator(".paste-progress", { hasText: "Goal 1 of 2" }).waitFor();
  assert.equal(await focused(page), "Paste build");
  assert.equal(await page.getByText("didn't pass with them").count(), 0, "a correction was never expected to pass");
  assert.match(await editor(page), new RegExp(`- Fee\\(-2\\) == 10[\\s\\S]*- Main\\(20, -2\\) == ${right}`));
  const { Fee } = scaled(10);
  await replies(page, right === 30 ? { Fee } : { Fee, Main: "if fee == 10:\n    return total + 11\nreturn total + fee" });
  await question(page, "Question 2 of 3");
  assert.equal(await page.evaluate(() => window.sought), 2, "changed source gets new questions");
  const seen = ["-2"];
  for (const n of [2, 3]) {
    await question(page, `Question ${n} of 3`);
    const [, weight] = /weight: (\S+)/.exec(await asked(page).innerText());
    assert.ok(!seen.includes(weight), "nothing is asked twice");
    seen.push(weight);
    await button(asked(page), "Not sure").click();
  }
  await said(page, "Skipped. That was the last question.");
  assert.equal(await asked(page).locator("h2").count(), 0, "nothing to save");
  assert.equal(await focused(page), "Run");
  // Built again as it is, it has had its three.
  await button(page, "Back to the draft").click();
  await build(page);
  await tab(page, "Run").and(page.locator("[aria-selected=true]")).waitFor();
  assert.equal(await asked(page).locator("h2").count(), 0);
  await clean(page, "corrected");
  await page.context().close();
}

// A corrected step that contradicts a confirmed example: no build, and the card says so.
async function contradiction() {
  const page = await opened(1440, scale);
  await build(page, { ...scaled(), Main: "if total > 100:\n    return total\nreturn total + fee" });
  await question(page, "Question 1 of 3");
  assert.match(await asked(page).innerText(), /total: 101/);
  await button(asked(page), "No, correct it").click();
  await asked(page).getByLabel("answer", { exact: true }).fill("107");
  await button(asked(page), "Save this answer").click();
  await button(asked(page), "Correct it, step 1").click();
  await asked(page).getByLabel("answer", { exact: true }).fill("6");
  await button(asked(page), "Save this answer").click();
  await page.evaluate(() => window.prompts = 0);
  await button(asked(page), "Save and build again").click();
  await draftTitle(page).waitFor();
  await said(page, "An answer doesn't agree with the rest of the program. Its card says why.");
  await card(page, "Example 1 you added to Fee").getByText("VL0506", { exact: false }).waitFor();
  assert.equal(await page.evaluate(() => window.prompts), 0);
  await capture(page, "contradiction", card(page, "Example 1 you added to Fee"));
  await fits(page, "a contradiction");
  await page.context().close();
}

// A false check on the paste panel and in the draft view, each with both offers.
async function falseCheck(width) {
  const first = "Check 1 of Main", wrong = "Check 3 of Main";
  const page = await opened(width, checked, [first]);
  const failed = page.locator(".failed");
  const shown = async () => {
    await failed.waitFor();
    const text = await failed.innerText();
    assert.match(text, /The check may be wrong, or this attempt at the program was\./);
    assert.match(text, /Check 3 of Main: the result is more than 0\s/, "the draft's own check, not the source's second");
    const [, n, result] = /n: (-?[\d.]+)\s+The program answered\s+(-?[\d.]+)/.exec(text);
    assert.equal(Number(result), Number(n) + 1);
    assert.ok(Number(result) <= 0);
    return n;
  };
  await build(page);
  await reply(page, "return n + 1");
  let n = await shown();
  await button(page, "Copy retry prompt").waitFor();
  await failed.getByText("Either way ends this paste build and goes back to your draft.", { exact: false }).waitFor();
  assert.ok(await page.evaluate(() => {
    const copy = [...document.querySelectorAll(".paste-panel button")].find(b => b.textContent === "Copy retry prompt");
    return !!(copy.compareDocumentPosition(document.querySelector(".failed")) & Node.DOCUMENT_POSITION_FOLLOWING);
  }), "the retry prompt comes first");
  await capture(page, "failed-paste", failed);
  await fits(page, "a false check on the paste panel");

  // Say the answer: the build ends, and the form is open in the draft view with the focus.
  await button(failed, "Say what the answer should be").click();
  await draftTitle(page).waitFor();
  await page.waitForFunction(() => document.activeElement.closest(".draft-view .failed .changes"));
  assert.equal(await page.locator(".paste-panel").count(), 0);
  await page.locator(".draft-view .build").getByText("Your answer for Main has a change that isn't saved.", { exact: false }).waitFor();
  await failed.getByLabel("answer", { exact: true }).fill("4");
  await capture(page, "failed-answer", failed);
  await fits(page, "an answer in the draft view");
  // It stays while the view is away.
  await button(page, "Show results").click();
  await button(page, "Back to the draft").click();
  assert.equal(await failed.getByLabel("answer", { exact: true }).inputValue(), "4");
  await button(failed, "Save this answer").click();
  await said(page, "Added your example to Main.");
  const added = card(page, "Example 1 you added to Main");
  await added.waitFor();
  assert.ok(await page.evaluate(() => !!document.activeElement.closest('[data-item="g0.added0"]')), "the focus goes to its card");
  assert.ok((await editor(page)).includes(`Main(${n}) == 4`));
  await failed.waitFor({ state: "detached" });
  await button(added, "Remove").click();
  await added.waitFor({ state: "detached" });
  assert.equal(await focused(page), "Your draft");

  // Drop it from the paste panel.
  await build(page);
  await reply(page, "return n + 1");
  await shown();
  await button(failed, "Drop this check").click();
  await draftTitle(page).waitFor();
  await said(page, "Rejected Check 3 of Main.");
  await card(page, wrong).getByText("Rejected", { exact: true }).waitFor();
  assert.ok(await page.evaluate(() => !!document.activeElement.closest('[data-item="g0.check2"]')));
  await failed.waitFor({ state: "detached" });
  assert.ok(!(await editor(page)).includes("result > 0"));

  // A build that ends failed shows it in the draft view, with the same two ways out.
  await button(card(page, wrong), "Undo").click();
  await button(card(page, wrong), "Confirm").click();
  await said(page, "Confirmed Check 3 of Main.");
  await build(page);
  for (let i = 0; i < 6 && await page.locator(".paste-panel").count(); i++) {
    await reply(page, "return n + 1");
    await page.waitForFunction(() => !document.querySelector(".paste-panel") ||
      document.querySelector(".paste-panel textarea:not([readonly])")?.value === "");
  }
  await draftTitle(page).waitFor();
  n = await shown();
  await failed.getByText("To try again, build once more.", { exact: false }).waitFor();
  await capture(page, "failed-draft", failed);
  await fits(page, "a false check in the draft view");
  await button(failed, "Say what the answer should be").click();
  assert.ok(await page.evaluate(() => document.activeElement.matches(".failed .changes input")));
  await button(failed, "Go back").click();
  assert.equal(await focused(page), "Drop this check");
  await button(failed, "Drop this check").click();
  await card(page, wrong).getByText("Rejected", { exact: true }).waitFor();
  // What the step said is gone with the next build, whatever comes of it.
  await build(page);
  await button(page.locator(".paste-panel"), "Cancel").click();
  await draftTitle(page).waitFor();
  assert.equal(await page.locator(".draft-view [role=status]").innerText(), "");
  await build(page, { Main: "return n + 1" });
  await tab(page, "Run").and(page.locator("[aria-selected=true]")).waitFor();
  await page.context().close();
}

// Without a draft: the notice has the source's text and stands on both panels, a false check has facts and no offers.
async function noDraft(width) {
  const page = await visit("#gallery=" + encodeURIComponent("examples/beginner/double_then_add_one.velme"), width);
  if (phone(page)) await tab(page, "Code").click();
  await replaceSource(page, checked.replace("- if n > 5 then result == n\n", "- if n > 10 and n < 5 then result == 0\n"));
  const paste = async () => {
    await press(page, "Build");
    await button(dialog(page), "Paste prompt").click();
    await answer(page).waitFor();
  };
  await said(page, "Check finished");
  await paste();
  await reply(page, "return n + 1");
  const failed = page.locator(".failed");
  await failed.waitFor();
  assert.match(await failed.innerText(), /Check 3 of Main[\s\S]*Inputs\s+\{"n":-?\d+\}\s+The program answered\s+-?\d+/);
  assert.equal(await failed.getByRole("button").count(), 0, "no draft, no offers");
  await capture(page, "failed-no-draft", failed);
  await fits(page, "a false check without a draft");
  await reply(page, "if n < 0:\n    return 1\nreturn n + 1");
  await page.getByText("Build finished").first().waitFor();
  assert.match(await page.locator("#panel .weak").innerText(), /^Main: if n > 10 and n < 5 then result == 0/);
  await capture(page, "weak-no-draft", page.locator("#panel"));
  await fits(page, "a notice without a draft");
  await tab(page, "Run").click();
  await page.locator("#panel .weak").waitFor();
  assert.equal(await asked(page).count(), 0, "questions are for a draft");
  // It goes with its revision.
  if (phone(page)) await tab(page, "Code").click();
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.insertText("# mine");
  await tab(page, "Run").click();
  await page.locator("#panel .weak").waitFor({ state: "detached" });
  await page.context().close();
}

// An answer called right waits through a change of the draft. When the program doesn't give it any more, the page says why
// saving it needs a prompt after all.
async function heldAnswer() {
  const last = "Check 3 of Main";
  const page = await opened(1440, checked, ["Check 1 of Main", last]);
  await build(page, { Main: "if n > 50:\n    return n + 2\nreturn n + 1" });
  await question(page, "Question 1 of ");
  const [, n, result] = /n: (\S+)\s+The program answered\s+(\S+)/.exec(await asked(page).innerText());
  assert.equal(Number(result), Number(n) + 2);
  await button(asked(page), "Yes").click();
  await button(page, "Back to the draft").click();
  await button(card(page, last), "Undo").click();
  await button(card(page, last), "Confirm").click();
  await said(page, "Confirmed Check 3 of Main.");
  assert.equal(await asked(page).count(), 0);
  // The new check is false for the program as it is, so this one needs a prompt too.
  await build(page, { Main: "if n < 0:\n    return 1\nreturn n + 1" });
  // Until the search ends the page offers to save the answer it holds, and then the next question takes that place.
  await question(page, "Question 2 of ");
  while (await button(asked(page), "Not sure").count()) {
    assert.ok(!(await asked(page).innerText()).includes(`n: ${n}\n`), "nothing is asked twice");
    const heading = await asked(page).innerText();
    await button(asked(page), "Not sure").click();
    await page.waitForFunction(text => document.querySelector(".questions").innerText !== text, heading);
  }
  await button(asked(page), "Save my answers").click();
  await page.getByText("Your answers are saved, but the program as it is didn't pass with them").waitFor();
  await capture(page, "saved-prompt");
  await fits(page, "a prompt after saving");
  await replies(page, { Main: "if n > 50:\n    return n + 2\nif n < 0:\n    return 1\nreturn n + 1" });
  await tab(page, "Run").and(page.locator("[aria-selected=true]")).waitFor();
  assert.ok((await editor(page)).includes(`- Main(${n}) == ${result}`));
  await page.context().close();
}

// A hand edit drops the questions; a press for the Worker ends the search, and the program runs.
async function givingWay() {
  const page = await opened(1440, fees);
  await watchSearch(page);
  await page.evaluate(() => { window.hold = true; });
  await build(page, feeBodies);
  await page.waitForFunction(() => window.sought === 1);
  assert.equal(await page.getByText("Working…").count(), 0, "the search says nothing");
  await page.locator("#panel .run-form").getByLabel("total", { exact: true }).fill("1");
  await page.locator("#panel .run-form").getByLabel("weight", { exact: true }).fill("2");
  await run(page, "Main(1, 2) = 6");
  await said(page, "Velme didn't get to look for questions about this program.");
  await capture(page, "gave-way", page.locator("#panel"));

  await page.evaluate(() => window.hold = false);
  await button(page, "Back to the draft").click();
  await build(page);
  await question(page, "Question 1 of 3");
  assert.equal(await page.evaluate(() => window.sought), 2, "retry a stopped search");
  await page.locator(".cm-content").click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.insertText("# mine");
  await asked(page).waitFor({ state: "detached" });
  assert.equal(await page.locator("#panel .weak").count(), 0);
  await clean(page, "a hand edit");
  await page.context().close();
}

// A save that waits for a run belongs to its question (P14e3 review, finding 1).
async function waitingSave() {
  const page = await opened(1440, scale);
  await build(page, scaled());
  await question(page, "Question 1 of 3");
  const form = page.locator("#panel .run-form");
  const hold = async () => {
    await page.evaluate(() => { window.holdRuns = true; window.releaseRun = undefined; });
    await form.getByLabel("total", { exact: true }).fill("30");
    await form.getByLabel("weight", { exact: true }).fill("2");
    await button(page, "Run").click();
    await page.waitForFunction(() => window.releaseRun);
  };
  const release = async () => {
    await page.evaluate(() => { window.holdRuns = false; window.releaseRun(); });
    await page.locator("#output").filter({ hasText: "Main(30, 2) = 35" }).waitFor();
  };
  const correct = async value => {
    await button(asked(page), "No, correct it").click();
    await asked(page).getByLabel("answer", { exact: true }).fill(value);
    await button(asked(page), "Save this answer").click();
    await said(page, "Working…");
  };
  // Going back takes the save back, and the next question isn't given its answer.
  await hold();
  await correct("31");
  await button(asked(page), "Go back").click();
  await button(asked(page), "Yes").click();
  await question(page, "Question 2 of 3");
  await release();
  await page.waitForTimeout(500);
  assert.equal(await asked(page).locator("h2").innerText(), "Is this answer right?");
  await question(page, "Question 2 of 3");
  assert.equal(await page.evaluate(() => window.lines.includes("You corrected the answer.")), false);
  // So does changing the text: what was typed since stays open, and nothing is said of a refusal.
  await hold();
  await correct("31");
  await asked(page).getByLabel("answer", { exact: true }).fill("32");
  await release();
  await page.waitForTimeout(500);
  assert.equal(await asked(page).getByLabel("answer", { exact: true }).inputValue(), "32");
  assert.equal(await asked(page).locator(".field-error").count(), 0);
  // Another tab and back doesn't: it is saved once the run ends.
  await hold();
  await button(asked(page), "Save this answer").click();
  await tab(page, "Lock").click();
  await tab(page, "Run").click();
  await release();
  await asked(page).getByRole("heading", { name: "Is one of these wrong?" }).waitFor();
  await page.context().close();

  // An answer with no steps would start the build itself. Taken back, it adds nothing.
  const alone = await opened(1440, checked, ["Check 1 of Main", "Check 3 of Main"]);
  await build(alone, { Main: "if n > 50:\n    return n + 2\nreturn n + 1" });
  await question(alone, "Question 1 of ");
  await alone.evaluate(() => { window.holdRuns = true; });
  await alone.locator("#panel .run-form").getByLabel("n", { exact: true }).fill("3");
  await button(alone, "Run").click();
  await alone.waitForFunction(() => window.releaseRun);
  await button(asked(alone), "No, correct it").click();
  await asked(alone).getByLabel("answer", { exact: true }).fill("77");
  await button(asked(alone), "Save and build again").click();
  await button(asked(alone), "Go back").click();
  await alone.evaluate(() => { window.holdRuns = false; window.releaseRun(); });
  await alone.locator("#output").filter({ hasText: "Main(3) = 4" }).waitFor();
  await alone.waitForTimeout(500);
  assert.ok(!(await editor(alone)).includes("77"), "a correction taken back adds nothing");
  await question(alone, "Question 1 of ");
  await clean(alone, "a save taken back");
  await alone.context().close();
}

// A step of the draft that leaves the source alone doesn't lose the search (P14e3 review, finding 2).
async function sameSource() {
  const waiting = "Check 1 of Fee";
  const page = await opened(1440, fees, [], [waiting]);
  await watchSearch(page);
  await page.evaluate(() => { window.hold = true; });
  await build(page, feeBodies);
  await page.waitForFunction(() => window.releaseQuestions);
  await button(page, "Back to the draft").click();
  await button(card(page, waiting), "Reject").click();
  await card(page, waiting).getByText("Rejected", { exact: true }).waitFor();
  await button(page, "Show results").click();
  await page.evaluate(() => { window.hold = false; window.releaseQuestions(); });
  await question(page, "Question 1 of 3");
  await button(asked(page), "Yes").click();
  await question(page, "Question 2 of 3");
  await page.context().close();
}

// A corrected step and a corrected answer can be taken back (P14e3 review, finding 3).
async function takenBack(width) {
  const page = await opened(width, scale);
  await build(page, scaled());
  await question(page, "Question 1 of 3");
  const type = async value => {
    await asked(page).getByLabel("answer", { exact: true }).fill(value);
    await button(asked(page), "Save this answer").click();
  };
  await button(asked(page), "No, correct it").click();
  await type("31");
  await button(asked(page), "Correct it, step 1").click();
  await type("10");
  await asked(page).getByText("Your answer", { exact: true }).waitFor();
  await capture(page, "corrected-step", page.locator("#panel"));
  await fits(page, "a corrected step");
  await button(asked(page), "Correct it, step 1").click();
  await type("0");
  await said(page, "This step has the program's answer again.");
  assert.equal(await focused(page), "None of these");
  assert.match(await asked(page).locator("li").first().innerText(), /It answered\s+0/);
  // Its own answer as it stands is still no correction.
  await button(asked(page), "Correct it, step 1").click();
  await type("0");
  await asked(page).locator(".field-error", { hasText: "This is the answer the program gave." }).waitFor();
  await button(asked(page), "Go back").click();

  await button(asked(page), "Change your answer").click();
  assert.equal(await asked(page).getByLabel("answer", { exact: true }).inputValue(), "31");
  assert.ok(await page.evaluate(() => document.activeElement.matches(".questions input")));
  await type("30");
  await button(asked(page), "Change your answer").click();
  assert.equal(await asked(page).getByLabel("answer", { exact: true }).inputValue(), "30");
  await button(asked(page), "Go back").click();
  await button(asked(page), "Yes").click();
  await question(page, "Question 2 of 3");
  await page.context().close();
}

// Without the draft's main goal in the source there is nothing to ask, also when a goal is named as the run goal is
// (P14e3 review, finding 4).
async function noMainGoal() {
  const named = fees.replace("goal Main(", "goal Total(").replace("Main(20, 2)", "Total(20, 2)").replaceAll("Fee", "Main");
  for (const [program, main, child] of [[fees, "Main", "Fee"], [named, "Total", "Main"]]) {
    const page = await opened(1440, program, [], ["Goal " + main, "Example 1 of " + main]);
    await watchSearch(page);
    await build(page, { [child]: feeBodies.Fee });
    await tab(page, "Run").and(page.locator("[aria-selected=true]")).waitFor();
    await page.locator("#panel .weak").waitFor();
    await page.waitForTimeout(500);
    assert.equal(await page.evaluate(() => window.sought), 0, main);
    assert.equal((await asked(page).innerText()).trim(), "", main);
    await page.context().close();
  }
}

// What is asked and answered goes only to the Worker that runs the program: no other message, the state Worker's
// included, no link, address, storage or console line has it (R-WEB-22; P14e3 review, finding 5).
async function kept() {
  const page = await opened(1440, fees);
  const logged = [];
  page.on("console", message => logged.push(message.text()));
  await page.evaluate(() => {
    window.messages = [];
    const text = (value, depth = 0) => {
      if (value instanceof ArrayBuffer) return new TextDecoder().decode(value.slice(0));
      if (ArrayBuffer.isView(value)) return new TextDecoder().decode(value.slice());
      if (value && typeof value === "object" && depth < 8) {
        return Object.entries(value).map(([key, item]) => key + " " + text(item, depth + 1)).join("\n");
      }
      return String(value);
    };
    for (const target of [Worker.prototype, MessagePort.prototype]) {
      const { postMessage } = target;
      target.postMessage = function (data, transfers) {
        window.messages.push([data?.op ?? "port", text(data)]);
        return postMessage.call(this, data, transfers);
      };
    }
  });
  // The numbers of the first question are nowhere in the program or its code.
  await build(page, { ...feeBodies, Main: "if total > 4815162:\n    return total + 2650000\nreturn total + fee" });
  await question(page, "Question 1 of ");
  const shown = await asked(page).innerText();
  assert.match(shown, /total: 4815163\s[\s\S]*answered\s+7465163/, shown);
  await button(asked(page), "No, correct it").click();
  await asked(page).getByLabel("answer", { exact: true }).fill("7465199");
  await button(asked(page), "Save this answer").click();
  await button(asked(page), "Change your answer").click();
  await button(asked(page), "Go back").click();
  await button(asked(page), "Yes").click();
  await question(page, "Question 2 of ");
  await press(page, "Share");
  const link = await dialog(page).getByLabel("Project link").inputValue();
  const project = JSON.stringify(unpack(new URL(link).hash));
  assert.match(project, /goal Main/);
  const values = /4815163|7465163|7465199/;
  assert.doesNotMatch(project, values, "the link");
  assert.doesNotMatch(await dialog(page).innerText(), values, "the dialog");
  const { messages, places } = await page.evaluate(() => ({ messages: window.messages,
    places: JSON.stringify([{ ...localStorage }, { ...sessionStorage }, location.href, history.state, document.cookie]) }));
  assert.doesNotMatch(places, values, "storage and address");
  assert.doesNotMatch(logged.join("\n"), values, "the console");
  assert.ok(messages.some(([op]) => op === "step"), "the state Worker's messages are seen");
  const holding = [...new Set(messages.filter(([, text]) => values.test(text)).map(([op]) => op))];
  assert.deepEqual(holding, ["draft"], "only the trial of the corrected answer has them");
  await page.context().close();
}

// Values are the program's: markup and marks that don't show are text, every digit stays, and none is in Velme's frame.
async function untrusted() {
  const page = await opened(1440, `${header}
goal Main(note: Text, amount: Number, n: Number) -> Text:
    plan: "Give the note, and no for an n over 50."
    examples:
        - Main("<b>hi</b>\\u{202E}", 12345678901234567.25, 1) == "<b>hi</b>\\u{202E}"
`);
  await build(page, { Main: 'if n > 50:\n    return "no"\nreturn note' });
  await question(page, "Question 1 of ");
  const text = await asked(page).innerText();
  assert.ok(text.includes("<b>hi</b>") && text.includes("12345678901234567.25"), text);
  assert.ok(!text.includes("\u202E"), "a mark that turns the text around is escaped");
  assert.match(text, /202E/i);
  assert.equal(await asked(page).locator("b", { hasText: "hi" }).count(), 0);
  assert.ok(!(await asked(page).locator(".trusted").allInnerTexts()).join().includes("<b>"), "no value in the trusted frame");
  await fits(page, "untrusted values");
  await page.context().close();
}

const notice = "It holds characters that show as nothing.";
const once = async at => assert.equal(await at.getByText(notice, { exact: true }).count(), 1, await at.innerText());
const hiddenBody = 'if n > 50:\n    return "ok\u200b"\nreturn "ok"';

async function hiddenAnswer() {
  const page = await opened(1440, `${header}
goal Main(n: Number) -> Text:
    plan: "Give the note."
    examples:
        - Main(1) == "ok"
`);
  await build(page, { Main: hiddenBody });
  await question(page, "Question 1 of 1");
  await once(asked(page));
  await capture(page, "hidden", asked(page));
  await button(asked(page), "Yes").click();
  await button(asked(page), "Save my answers").click();
  await page.waitForFunction(() => window.lines.filter(line => line.startsWith("Build finished")).length >= 2);
  await button(page, "Back to the draft").click();
  const added = card(page, "Example 1 you added to Main");
  await added.waitFor();
  await once(added);
  await page.context().close();
}

async function hiddenStep() {
  const page = await opened(1440, `${header}
goal Note(n: Number) -> Text:
    plan: "Give the note."
    examples:
        - Note(1) == "ok"

goal Main(n: Number) -> Text:
    call:
        note = Note(n)
    plan: "Give the note."
    examples:
        - Main(1) == "ok"
`);
  await build(page, { Note: hiddenBody, Main: "return note" });
  await question(page, "Question 1 of 1");
  await button(asked(page), "No, correct it").click();
  const field = asked(page).getByLabel("answer", { exact: true });
  await field.fill("new");
  await button(asked(page), "Save this answer").click();
  const step = asked(page).locator("section > ol > li");
  await step.waitFor();
  await once(step);
  await button(asked(page), "Correct it, step 1").click();
  await field.fill("visible");
  await button(asked(page), "Save this answer").click();
  await step.getByText("Your answer").waitFor();
  assert.equal(await step.getByText(notice).count(), 0);
  await page.context().close();
}

async function hiddenInput() {
  const page = await opened(1440, `${header}
goal Main(note: Text, n: Number) -> Text:
    plan: "Give the note."
    examples:
        - Main("ok\\u{200b}", 1) == "ok"
`);
  await once(card(page, "Example 1 of Main"));
  await build(page, { Main: 'if n > 50:\n    return "no"\nreturn "ok"' });
  await question(page, "Question 1 of 1");
  assert.ok((await asked(page).innerText()).includes("\u200b"));
  await once(asked(page));
  await page.context().close();
}

async function hiddenFailure() {
  const page = await opened(1440, `${header}
goal Main(n: Number) -> Text:
    plan: "Give the note."
    check:
        - result == "ok"
    examples:
        - Main(1) == "ok"
`);
  await build(page);
  await reply(page, 'if n < 0:\n    return "ok\u200b"\nreturn "ok"');
  const failed = page.locator(".failed");
  await failed.waitFor();
  await once(failed);
  await page.context().close();
}

// The whole of it by keyboard, with the focus always on something.
async function keyboard() {
  const page = await opened(1440, fees);
  await build(page, feeBodies);
  await question(page, "Question 1 of 3");
  const to = async name => {
    for (let i = 0; i < 40 && await focused(page) !== name; i++) {
      await page.keyboard.press("Tab");
      assert.notEqual(await focused(page), "nothing");
    }
    assert.equal(await focused(page), name);
  };
  await to("Yes");
  await page.keyboard.press("Enter");
  await question(page, "Question 2 of 3");
  await to("No, correct it");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => document.activeElement.matches(".questions input"));
  // Another tab and back keeps the form open and leaves the focus on the tab.
  await tab(page, "Lock").click();
  await tab(page, "Run").click();
  await asked(page).locator(".changes").waitFor();
  assert.equal(await focused(page), "Run");
  await to("Go back");
  await page.keyboard.press("Enter");
  assert.equal(await focused(page), "Is this answer right?");
  await to("Not sure");
  await page.keyboard.press("Enter");
  await question(page, "Question 3 of 3");
  await to("Not sure");
  await page.keyboard.press("Enter");
  await to("Save my answers");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => document.activeElement.id === "tab-Run");
  assert.ok((await editor(page)).includes("Main(101, 2) == 101"));
  await clean(page, "the keyboard");
  await page.context().close();
}

const cases = { hiddenAnswer, hiddenStep, hiddenInput, hiddenFailure, "right-1440": () => rightAnswers(1440), "right-390": () => rightAnswers(390), "correct-1440": () => correcting(1440),
  "correct-390": () => correcting(390), "false-1440": () => falseCheck(1440), "false-390": () => falseCheck(390),
  "none-1440": () => noDraft(1440), "none-390": () => noDraft(390), contradiction, heldAnswer, givingWay, untrusted,
  keyboard, waitingSave, sameSource, "back-1440": () => takenBack(1440), "back-390": () => takenBack(390), noMainGoal, kept };
// Every case, or the ones named after the site.
const named = process.argv.slice(3);
for (const name of named) assert.ok(Object.hasOwn(cases, name), "no case " + name);
try {
  await pool(4, Object.entries(cases).filter(([name]) => !named.length || named.includes(name)).map(([name, check]) => () => check().catch(error => {
    error.stack = name + ": " + error.stack;
    throw error;
  })));
  assert.deepEqual(errors, []);
} finally {
  clearTimeout(watchdog);
  await browser.close();
  await site.close?.();
}
console.log("questions checks passed");
process.exit(0);
