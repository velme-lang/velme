import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { chromium } from "playwright-core";
import { grants, serve } from "./pages.mjs";

const deadline = setTimeout(() => { console.error("paste gate deadline"); process.exit(1); }, 130000);
const zeroSiteDir = process.argv[2];
const allSiteDir = process.argv[3];
assert.ok(zeroSiteDir && allSiteDir, "usage: node tests/browser/paste.mjs <zero-site> <all-site>");

const zeroServer = await serve(zeroSiteDir);
const allServer = await serve(allSiteDir);
const browser = await chromium.launch();
const errors = [];
const captures = process.env.VELME_CAPTURE;
const capture = async (page, name) => {
  if (captures) await page.screenshot({ path: join(captures, name + ".png") });
};

function observe() {
  window.__pasteOps = [];
  window.__fetchCalls = [];
  window.__portMessages = [];
  window.__violations = [];
  window.__trackTimers = false;
  window.__activeDeadlineTimers = new Set();
  window.__corruptNextPasteSubmit = false;
  addEventListener("securitypolicyviolation", e =>
    window.__violations.push([e.violatedDirective, e.sourceFile, e.lineNumber, e.columnNumber]),
  );
  const origSetTimeout = window.setTimeout.bind(window);
  const origClearTimeout = window.clearTimeout.bind(window);
  window.setTimeout = (fn, ms, ...args) => {
    const id = origSetTimeout((...cbArgs) => {
      window.__activeDeadlineTimers.delete(id);
      return typeof fn === "function" ? fn(...cbArgs) : undefined;
    }, ms, ...args);
    if (window.__trackTimers && typeof ms === "number" && ms >= 20000) {
      window.__activeDeadlineTimers.add(id);
    }
    return id;
  };
  window.clearTimeout = id => {
    window.__activeDeadlineTimers.delete(id);
    return origClearTimeout(id);
  };
  const origFetch = window.fetch.bind(window);
  window.fetch = (...args) => {
    window.__fetchCalls.push(String(args[0]));
    return origFetch(...args);
  };
  const origPortPost = MessagePort.prototype.postMessage;
  MessagePort.prototype.postMessage = function (data, ...rest) {
    const summary = data && typeof data === "object"
      ? (typeof data.op === "string" ? data.op : Object.keys(data).sort().join(","))
      : String(data);
    window.__portMessages.push(summary);
    return origPortPost.call(this, data, ...rest);
  };
  const OrigWorker = window.Worker;
  window.Worker = class extends OrigWorker {
    postMessage(data, transfers) {
      if (data && typeof data.op === "string" && data.op !== "init") {
        window.__pasteOps.push(data.op);
        if (data.op === "paste_begin" && data.frame instanceof Uint8Array) {
          window.__lastPasteFrame = data.frame.slice();
        }
        if (data.op === "paste_submit" && window.__corruptNextPasteSubmit) {
          window.__corruptNextPasteSubmit = false;
          super.postMessage({ ...data, bad: 1 }, transfers);
          return;
        }
      }
      super.postMessage(data, transfers);
    }
  };
}

async function openPage(origin, viewport = { width: 1440, height: 900 }) {
  const page = await browser.newPage({ viewport });
  page.setDefaultTimeout(10000);
  page.on("pageerror", e => errors.push(String(e)));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  await page.addInitScript(observe);
  await page.addInitScript({ path: "tests/browser/node_modules/axe-core/axe.min.js" });
  await page.goto(origin + "/");
  await page.waitForFunction(() => window.velme?.manifest);
  return page;
}

async function assertClean(page, label) {
  assert.deepEqual(await page.evaluate(() => window.__violations), [], `${label}: CSP violation`);
  assert.deepEqual(errors, [], `${label}: console/page errors`);
}

async function assertAxe(page, label) {
  const violations = await page.evaluate(async () => {
    const report = await window.axe.run(document, {
      runOnly: { type: "tag", values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] },
    });
    return report.violations.map(v => [v.id, v.nodes.map(n => [n.target, n.failureSummary])]);
  });
  assert.deepEqual(violations, [], `${label}: axe violations`);
}

async function openAndInvalidateTwoGoals(page, tag = "paste test") {
  if (!(await page.locator(".cm-content").count())) {
    await page.locator(".card", { hasText: "double_then_add_one.velme" }).click();
    await page.locator(".cm-content").waitFor();
  }
  // Edit both Double and AddOne plans so both goals need synthesis in dependency order.
  await page.locator(".cm-content").click();
  await page.keyboard.press(process.platform === "darwin" ? "Meta+A" : "Control+A");
  const editedSource = [
    "language: velme/0.3",
    "",
    "goal Double(x: Number) -> Number:",
    `    plan: "Multiply x by 2 (${tag})."`,
    "    check:",
    "        - result == x * 2",
    "",
    "goal AddOne(x: Number) -> Number:",
    `    plan: "Add 1 to x (${tag})."`,
    "    check:",
    "        - result == x + 1",
    "",
    "goal Main(x: Number) -> Number:",
    "    call:",
    "        doubled = Double(x)",
    "        result = AddOne(doubled)",
    '    plan: "Double x, then add one."',
    "    examples:",
    "        - Main(4) == 9",
  ].join("\n");
  await page.keyboard.insertText(editedSource);
  await page.getByRole("status").filter({ hasText: /Edited|Check/ }).waitFor();
}

const resetCounters = page => page.evaluate(() => {
  window.__fetchCalls = [];
  window.__pasteOps = [];
  window.__portMessages = [];
});

async function assertSyntheticCopyRejected(page, panel) {
  const clicked = await page.evaluate(() => {
    window.__copied = [];
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: async t => { window.__copied.push(t); } },
    });
    const btn = Array.from(document.querySelectorAll(".paste-panel button")).find(b => b.textContent?.trim() === "Copy prompt");
    if (!btn) return false;
    btn.click(); // untrusted synthetic click
    return true;
  });
  assert.equal(clicked, true, "Copy prompt button must exist for synthetic-click check");
  assert.deepEqual(await page.evaluate(() => window.__copied), [], "synthetic click must not copy");
  assert.equal(await panel.getByText("Prompt copied").count(), 0, "synthetic click must not show copied");
}

async function assertNoRevertOnVisibleLockPanel(page, revertBtn, message) {
  const lockTab = page.getByRole("tab", { name: "Lock", exact: true });
  if (await lockTab.count()) await lockTab.click();
  await page.getByRole("heading", { name: "Project lock" }).waitFor();
  assert.equal(await revertBtn.count(), 0, message);
}

try {
  // === Scenario A: Zero-evidence release (paste works with zero direct providers) ===
  const page = await openPage(zeroServer.origin);
  await openAndInvalidateTwoGoals(page);
  await resetCounters(page);

  // Open Build dialog; Paste prompt must be available even with zero direct tuples.
  await page.getByRole("button", { name: "Build", exact: true }).click();
  const dialog = page.locator("dialog[open]");
  await dialog.waitFor();
  await dialog.getByText("No direct provider is enabled").waitFor();
  await dialog.getByRole("button", { name: "Paste prompt", exact: true }).click();

  // 1. Disclosure before Copy (R-WEB-11) and progress "Goal 1 of 2".
  const panel = page.getByRole("region", { name: "Paste build" });
  await panel.waitFor();
  await panel.getByText("Goal 1 of 2").waitFor();
  await panel.getByText("Double", { exact: false }).first().waitFor();
  await panel.getByText("paste · manual").waitFor();
  await panel.getByText("plan, types, checks and examples").waitFor();
  await panel.getByText("Third-party assistants may charge you or retain what you paste.").waitFor();
  await capture(page, "paste-goal1");
  await assertAxe(page, "paste panel goal 1");

  // Zero Fetch and zero provider-port traffic during paste.
  assert.equal(await page.evaluate(() => window.velme.portOpen), false, "provider port must stay closed");
  assert.deepEqual(await page.evaluate(() => window.__portMessages), [], "zero provider-port traffic during paste");
  assert.deepEqual(await page.evaluate(() => window.__fetchCalls), [], "zero Fetch during paste");
  const opsAfterStart = await page.evaluate(() => window.__pasteOps);
  assert.ok(opsAfterStart.includes("paste_begin"), "paste_begin control message sent");
  assert.equal(opsAfterStart.includes("attach_port"), false, "attach_port must never be sent for paste");
  assert.equal(opsAfterStart.includes("build"), false, "direct build must never be sent for paste");

  // 2. Fresh-gesture Copy rule: synthetic (untrusted) click must NOT copy.
  await assertSyntheticCopyRejected(page, panel);

  // Trusted user gesture copies exact prompt.
  await panel.getByRole("button", { name: "Copy prompt", exact: true }).click();
  await panel.getByText("Prompt copied").waitFor();
  const copiedGoal1 = await page.evaluate(() => window.__copied[0]);
  assert.ok(copiedGoal1 && copiedGoal1.includes("Double") && copiedGoal1.includes('single string field "body"'), "copied prompt text");

  // Clipboard refusal falls back to a selectable read-only textarea with the prompt.
  await page.evaluate(() => {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: async () => { throw new DOMException("denied", "NotAllowedError"); } },
    });
  });
  await panel.getByRole("button", { name: "Copy prompt", exact: true }).click();
  await panel.getByText("Clipboard access refused").waitFor();
  const fallbackBox = panel.getByLabel("Selectable prompt");
  await fallbackBox.waitFor();
  assert.equal(await fallbackBox.inputValue(), copiedGoal1, "fallback box holds exact prompt");
  await capture(page, "paste-fallback");

  // 3. Refused reply shows screened reason and "Copy retry prompt", resuming Goal 1.
  const replyBox = panel.getByLabel("Assistant reply");
  await replyBox.fill('{"body":"return x * 3"}');
  await panel.getByRole("button", { name: "Verify reply", exact: true }).click();
  await panel.getByRole("alert").filter({ hasText: "Previous reply refused: VL0503" }).waitFor();
  await panel.getByText("Goal 1 of 2").waitFor();
  const retryCopyBtn = panel.getByRole("button", { name: "Copy retry prompt", exact: true });
  await retryCopyBtn.waitFor();
  await capture(page, "paste-retry");

  // Restore clipboard and copy retry prompt; verify screened feedback & protected-candidate exclusion.
  await page.evaluate(() => {
    window.__copied = [];
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: async t => { window.__copied.push(t); } },
    });
  });
  await retryCopyBtn.click();
  await panel.getByText("Prompt copied").waitFor();
  const copiedRetry = await page.evaluate(() => window.__copied[0]);
  assert.ok(copiedRetry.includes("Retry: VL0503"), "retry prompt includes screened diagnostic");
  assert.equal(copiedRetry.includes("x * 3"), false, "protected candidate excluded from retry prompt");

  // 4. Submit valid fenced reply for Goal 1 -> advances to Goal 2 of 2 (AddOne) with Verified: Double.
  await replyBox.fill('Here is the solution:\n```json\n{"body":"return x * 2"}\n```');
  await panel.getByRole("button", { name: "Verify reply", exact: true }).click();
  await panel.getByText("Goal 2 of 2").waitFor();
  await panel.getByText("Verified: Double").waitFor();
  await capture(page, "paste-goal2");

  // 5. Submit valid bare reply for Goal 2 -> publishes one generation, shows Lock marks and Revert.
  await replyBox.fill('{"body":"return x + 1"}');
  await panel.getByRole("button", { name: "Verify reply", exact: true }).click();
  await panel.waitFor({ state: "detached" });
  await page.getByRole("heading", { name: "Project lock" }).waitFor();
  await page.getByText(/Double · locked · (added|changed)/).waitFor();
  await page.getByText(/AddOne · locked · (added|changed)/).waitFor();
  const revertBtn = page.getByRole("button", { name: "Revert to previous lock", exact: true });
  await revertBtn.waitFor();
  await capture(page, "paste-published-lock");

  // Run the newly paste-built project -> Main(4) = 9.
  await page.getByRole("button", { name: "Run", exact: true }).click();
  await page.locator("#output").filter({ hasText: "Main(4) = 9" }).waitFor();

  // Revert to previous lock works after a paste build.
  await page.getByRole("tab", { name: "Lock", exact: true }).click();
  await revertBtn.click();
  await page.getByRole("status").filter({ hasText: "Reverted to previous lock" }).waitFor();
  await assertNoRevertOnVisibleLockPanel(page, revertBtn, "revert button clears after reverting");

  // Still zero Fetch and zero provider-port traffic.
  assert.equal(await page.evaluate(() => window.velme.portOpen), false, "provider port stayed closed");
  assert.deepEqual(await page.evaluate(() => window.__portMessages), [], "zero provider-port traffic across paste + run + revert");
  assert.deepEqual(await page.evaluate(() => window.__fetchCalls), [], "zero Fetch across paste + run + revert");

  // 6. Cancel during Goal 2 discards staged generation and publishes nothing.
  await openAndInvalidateTwoGoals(page, "cancel test");
  await page.getByRole("button", { name: "Build", exact: true }).click();
  await dialog.getByRole("button", { name: "Paste prompt", exact: true }).click();
  await panel.getByText("Goal 1 of 2").waitFor();
  await replyBox.fill('{"body":"return x * 2"}');
  await panel.getByRole("button", { name: "Verify reply", exact: true }).click();
  await panel.getByText("Goal 2 of 2").waitFor();
  await panel.getByRole("button", { name: "Cancel", exact: true }).click();
  await panel.waitFor({ state: "detached" });
  await page.getByRole("status").filter({ hasText: "Paste cancelled" }).waitFor();
  await assertNoRevertOnVisibleLockPanel(page, revertBtn, "cancelled paste must not publish a generation");

  // 7. Edit during Goal 2 discards staged generation and publishes nothing.
  await openAndInvalidateTwoGoals(page, "edit test");
  await page.getByRole("button", { name: "Build", exact: true }).click();
  await dialog.getByRole("button", { name: "Paste prompt", exact: true }).click();
  await panel.getByText("Goal 1 of 2").waitFor();
  await replyBox.fill('{"body":"return x * 2"}');
  await panel.getByRole("button", { name: "Verify reply", exact: true }).click();
  await panel.getByText("Goal 2 of 2").waitFor();
  await page.locator(".cm-content").click();
  await page.keyboard.type(" ");
  await panel.waitFor({ state: "detached" });
  await assertNoRevertOnVisibleLockPanel(page, revertBtn, "edit during paste must discard staged generation");
  // Wait for the post-edit automatic Check to finish before step 8 calls beginPaste (P7p2b review finding 6).
  await page.getByRole("status").filter({ hasText: /^Check (finished|· problems found|failed|stopped at the limit)/ }).waitFor();

  // 8. Controller-level stale & duplicate submission refusal, resume, plus Finding 1 & 2 regressions.
  // Arch F6 (D-310): the grants are minted by a click, then spent only after the page's user activation has expired
  // (Chromium keeps it about 5 s), as a paste queued behind a long Check would be; a call without one is refused.
  // Playwright evaluates with a user gesture, so the expiry is awaited inside the same evaluate that spends them.
  await grants(page, 4);
  const staleCheck = await page.evaluate(async () => {
    const frame = window.__lastPasteFrame;
    if (!frame) throw Error("missing captured paste frame");
    const started = performance.now();
    while (navigator.userActivation.isActive && performance.now() - started < 15_000) {
      await new Promise(resolve => setTimeout(resolve, 250));
    }
    if (navigator.userActivation.isActive) throw Error("user activation must expire before the grants are spent");
    if (window.velme.grant() !== undefined) throw Error("no grant without user activation");
    const unasked = await window.velme.beginPaste(frame, { revision: "42", lockGeneration: "3" }).then(() => "ok", e => e.message);
    if (unasked !== "user_activation") throw Error("a paste start without a grant must be refused, got " + unasked);
    const session = await window.velme.beginPaste(frame, { revision: "42", lockGeneration: "3" }, window.__grants.shift());
    if (!("submit" in session)) throw Error("expected PasteSession");
    const p = session.prompt;
    const bads = [
      { revision: "43" },
      { lock_generation: "4" },
      { goal: "OtherGoal" },
      { key: "b3:0000" },
      { attempt: 1 },
      { exchange: "999" },
      { session: "999" },
    ];
    for (const override of bads) {
      let failed = "";
      try {
        await session.submit('{"body":"return x * 2"}', override);
      } catch (e) {
        failed = e.message;
      }
      if (failed !== "stale_handle") throw Error("expected stale_handle for " + JSON.stringify(override) + ", got " + failed);
    }

    // Regression test for P7p2b review finding 2 (part A): page rejects oversized replies before
    // sending to the Worker and keeps the paste session alive.
    const opsBeforeOversize = window.__pasteOps.filter(o => o === "paste_submit").length;
    let oversizeErr = "";
    try {
      await session.submit("x".repeat(p.max_reply_bytes + 1));
    } catch (e) {
      oversizeErr = e.message;
    }
    if (oversizeErr !== "reply_too_large") throw Error("expected reply_too_large, got " + oversizeErr);
    const opsAfterOversize = window.__pasteOps.filter(o => o === "paste_submit").length;
    if (opsAfterOversize !== opsBeforeOversize) throw Error("oversized reply must not reach Worker");

    // Resume current goal with valid bindings succeeds.
    const step1 = await session.submit('{"body":"return x * 2"}');
    if (step1.kind !== "prompt" || step1.prompt.goal !== "AddOne") throw Error("expected AddOne after resume");
    // Replaying goal 1's consumed exchange id is refused as stale_handle.
    let dupErr = "";
    try {
      await session.submit('{"body":"return x + 1"}', {
        exchange: p.exchange, goal: p.goal, key: p.key, attempt: p.attempt,
      });
    } catch (e) {
      dupErr = e.message;
    }
    if (dupErr !== "stale_handle") throw Error("expected stale_handle on duplicate exchange, got " + dupErr);
    session.cancel();

    // Regression test for P7p2b review finding 1: cancelling while paste_submit is in flight must
    // clear the 30s deadline timer so a later timeout cannot wipe handlers or retire the Worker.
    window.__activeDeadlineTimers.clear();
    window.__trackTimers = true;
    const s1 = await window.velme.beginPaste(frame, { revision: "42", lockGeneration: "3" }, window.__grants.shift());
    if (!("submit" in s1)) throw Error("expected PasteSession for finding 1");
    const inflight = s1.submit('{"body":"return x * 2"}');
    s1.cancel();
    let cancelErr = "";
    try {
      await inflight;
    } catch (e) {
      cancelErr = e.message;
    }
    window.__trackTimers = false;
    if (cancelErr !== "cancelled") throw Error("expected cancelled for in-flight submit, got " + cancelErr);
    if (window.__activeDeadlineTimers.size !== 0) {
      throw Error("finding 1: cancelPaste leaked " + window.__activeDeadlineTimers.size + " deadline timer(s)");
    }

    // Regression test for P7p2b review finding 2 (part B): a non-stale_handle Worker submit error
    // must post paste_cancel so the Worker clears active_paste and a subsequent beginPaste succeeds.
    const s2 = await window.velme.beginPaste(frame, { revision: "42", lockGeneration: "3" }, window.__grants.shift());
    if (!("submit" in s2)) throw Error("expected PasteSession for finding 2");
    const cancelsBefore = window.__pasteOps.filter(o => o === "paste_cancel").length;
    window.__corruptNextPasteSubmit = true;
    let workerErr = "";
    try {
      await s2.submit('{"body":"return x * 2"}');
    } catch (e) {
      workerErr = e.message;
    }
    if (workerErr !== "malformed_protocol") throw Error("expected malformed_protocol, got " + workerErr);
    const cancelsAfter = window.__pasteOps.filter(o => o === "paste_cancel").length;
    if (cancelsAfter <= cancelsBefore) throw Error("finding 2: submit error did not post paste_cancel");
    const s3 = await window.velme.beginPaste(frame, { revision: "42", lockGeneration: "3" }, window.__grants.shift());
    if (!("submit" in s3)) throw Error("finding 2: subsequent beginPaste failed after submit error");
    s3.cancel();

    return { portOpen: window.velme.portOpen, goal1: p.goal, goal2: step1.prompt.goal };
  });
  assert.equal(staleCheck.portOpen, false);
  assert.equal(staleCheck.goal1, "Double");
  assert.equal(staleCheck.goal2, "AddOne");
  await assertClean(page, "Scenario A");
  await page.close();

  // === Scenario B: All-evidence release (explicit switch from direct to paste cancels direct build) ===
  const pageB = await openPage(allServer.origin);
  await openAndInvalidateTwoGoals(pageB);
  await resetCounters(pageB);

  await pageB.getByRole("button", { name: "Build", exact: true }).click();
  const dialogB = pageB.locator("dialog[open]");
  await dialogB.waitFor();
  await dialogB.getByLabel("API key").fill("sk-ant-test-key-switch-to-paste");
  await dialogB.getByRole("button", { name: "Use key", exact: true }).click();
  // Wait for direct build disclosure to be active.
  await dialogB.getByRole("button", { name: "Approve and Build", exact: true }).waitFor();
  assert.equal(await pageB.evaluate(() => window.velme.portOpen), true, "direct build opened provider port");
  await pageB.evaluate(() => { window.__fetchCalls = []; window.__portMessages = []; });

  // Switch to paste cancels the direct build without dispatching Fetch and opens Paste side panel.
  await dialogB.getByRole("button", { name: "Switch to paste", exact: true }).click();
  await dialogB.waitFor({ state: "hidden" });
  const panelB = pageB.getByRole("region", { name: "Paste build" });
  await panelB.waitFor();
  await panelB.getByText("Goal 1 of 2").waitFor();
  assert.deepEqual(await pageB.evaluate(() => window.__fetchCalls), [], "switching from direct to paste must make zero Fetch");
  // During the switch, direct build cancellation must not send approve/dispatch over the provider port (Finding 4).
  const switchPortMsgs = await pageB.evaluate(() => window.__portMessages);
  assert.equal(
    switchPortMsgs.some(m => m.includes("approve") || m.includes("dispatch")),
    false,
    `switching to paste must not approve/dispatch over provider port: ${JSON.stringify(switchPortMsgs)}`,
  );
  await pageB.evaluate(() => { window.__portMessages = []; });

  // Complete both goals via paste after switching.
  const replyBoxB = panelB.getByLabel("Assistant reply");
  await replyBoxB.fill('{"body":"return x * 2"}');
  await panelB.getByRole("button", { name: "Verify reply", exact: true }).click();
  await panelB.getByText("Goal 2 of 2").waitFor();
  await replyBoxB.fill('{"body":"return x + 1"}');
  await panelB.getByRole("button", { name: "Verify reply", exact: true }).click();
  await panelB.waitFor({ state: "detached" });
  await pageB.getByRole("heading", { name: "Project lock" }).waitFor();
  assert.deepEqual(await pageB.evaluate(() => window.__fetchCalls), [], "zero Fetch during switched paste build");
  assert.deepEqual(
    await pageB.evaluate(() => window.__portMessages),
    [],
    "zero provider-port traffic during switched paste build (Finding 4)",
  );
  await assertClean(pageB, "Scenario B");
  await pageB.close();

  // === Scenario C: Negative control (Finding 5) — broken variant skipping isTrusted guard MUST fail ===
  const bundleEntry = [...zeroServer.files.entries()].find(
    ([path, bytes]) => path.endsWith(".js") && bytes.toString("utf8").includes(".isTrusted") &&
      bytes.toString("utf8").includes("Prompt copied"),
  );
  assert.ok(bundleEntry, "controller bundle with isTrusted guard must exist");
  const [bundlePath, bundleBytes] = bundleEntry;
  const bundleSrc = bundleBytes.toString("utf8");
  const brokenSrc = bundleSrc.replace(/([A-Za-z_$][\w$]*)\.isTrusted/g, "true");
  assert.notEqual(brokenSrc, bundleSrc, "broken variant must strip isTrusted guard");
  const brokenBuf = Buffer.from(brokenSrc, "utf8");
  const oldSri = "sha256-" + createHash("sha256").update(bundleBytes).digest("base64");
  const newSri = "sha256-" + createHash("sha256").update(brokenBuf).digest("base64");
  const newBundleHex = createHash("sha256").update(brokenBuf).digest("hex");
  const origManifestBytes = zeroServer.files.get("/manifest.json");
  const oldManifestHex = createHash("sha256").update(origManifestBytes).digest("hex");
  const brokenManifest = structuredClone(zeroServer.manifest);
  brokenManifest.sha256[bundlePath.slice(1)] = newBundleHex;
  const brokenManifestBuf = Buffer.from(JSON.stringify(brokenManifest), "utf8");
  const newManifestHex = createHash("sha256").update(brokenManifestBuf).digest("hex");
  const indexHtml = zeroServer.files.get("/index.html").toString("utf8");
  const brokenIndex = indexHtml.replaceAll(oldSri, newSri).replaceAll(oldManifestHex, newManifestHex);
  zeroServer.state.replace.set(bundlePath, brokenBuf);
  zeroServer.state.replace.set("/manifest.json", brokenManifestBuf);
  zeroServer.state.replace.set("/index.html", Buffer.from(brokenIndex, "utf8"));
  try {
    const brokenPage = await openPage(zeroServer.origin);
    await openAndInvalidateTwoGoals(brokenPage, "negative control");
    await brokenPage.getByRole("button", { name: "Build", exact: true }).click();
    const brokenDialog = brokenPage.locator("dialog[open]");
    await brokenDialog.waitFor();
    await brokenDialog.getByRole("button", { name: "Paste prompt", exact: true }).click();
    const brokenPanel = brokenPage.getByRole("region", { name: "Paste build" });
    await brokenPanel.waitFor();
    await brokenPanel.getByText("Goal 1 of 2").waitFor();
    await assert.rejects(
      () => assertSyntheticCopyRejected(brokenPage, brokenPanel),
      { name: "AssertionError", message: /synthetic click must not copy/ },
      "broken variant skipping isTrusted guard must fail assertSyntheticCopyRejected",
    );
    await brokenPage.close();
  } finally {
    zeroServer.state.replace.clear();
  }
} catch (error) {
  console.error(errors.slice(0, 3), error);
  process.exitCode = 1;
} finally {
  clearTimeout(deadline);
  await browser.close();
  zeroServer.server.close();
  allServer.server.close();
}
