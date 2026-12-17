// AC-SEC-21: browser explicit provider build gate (R-SEC-22, R-WEB-10/11/12).
// Exercises all four closed tuples through Playwright request routing (zero external network).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "playwright-core";
import { checkHeaders, grants, parse, probeWorker, serve } from "./pages.mjs";

const watchdog = setTimeout(() => { console.error("provider gate deadline"); process.exit(1); }, 120_000);
const [zeroDir, allDir, subsetDir, mismatchDir] = process.argv.slice(2);
assert(zeroDir && allDir && subsetDir && mismatchDir, "expected four site directories");
assert.equal(basename(dirname(zeroDir)), "provider-zero", "provider gate requires a restaged baseline");

const SENTINEL = "sk-velme-sentinel-9f8e7d6c5b4a";
const SENTINEL_REPLACEMENT = "sk-velme-replacement-1a2b3c4d5e";
const CAPTURES = process.env.VELME_CAPTURE;

const ANTHROPIC_URL = "https://api.anthropic.com/v1/messages";
const OPENAI_URL = "https://api.openai.com/v1/responses";
const CORS_HEADERS = {
  "access-control-allow-origin": "*",
  "access-control-allow-methods": "POST, OPTIONS",
  "access-control-allow-headers": "content-type, x-api-key, authorization, anthropic-version, anthropic-dangerous-direct-browser-access",
  "access-control-expose-headers": "retry-after",
};

const TUPLES = [
  {
    id: "anthropic-messages-haiku-5-5",
    provider: "anthropic",
    model: "claude-haiku-5-5",
    url: ANTHROPIC_URL,
    codec: "messages",
    credentialHeader: "x-api-key",
    forbiddenHeader: "authorization",
  },
  {
    id: "anthropic-messages-sonnet-5-5",
    provider: "anthropic",
    model: "claude-sonnet-5-5",
    url: ANTHROPIC_URL,
    codec: "messages",
    credentialHeader: "x-api-key",
    forbiddenHeader: "authorization",
  },
  {
    id: "openai-responses-gpt-6.3-astra",
    provider: "openai",
    model: "gpt-6.3-astra",
    url: OPENAI_URL,
    codec: "responses",
    credentialHeader: "authorization",
    forbiddenHeader: "x-api-key",
  },
  {
    id: "openai-responses-gpt-6.1-sol",
    provider: "openai",
    model: "gpt-6.1-sol",
    url: OPENAI_URL,
    codec: "responses",
    credentialHeader: "authorization",
    forbiddenHeader: "x-api-key",
  },
];

function codecSuccess(codec, bodyExpr = "return x * 2") {
  if (codec === "messages") {
    return JSON.stringify({
      stop_reason: "tool_use",
      content: [{ type: "tool_use", name: "write_goal", input: { body: bodyExpr } }],
      usage: { input_tokens: 90, output_tokens: 14 },
    });
  }
  return JSON.stringify({
    status: "completed",
    output: [{ type: "message", content: [{ type: "output_text", text: JSON.stringify({ body: bodyExpr }) }] }],
    usage: { input_tokens: 95, output_tokens: 16 },
  });
}

function observeProvider() {
  window.violations = [];
  window.traceSeq = 0;
  window.portTrace = [];
  window.abortTrace = [];
  window.workerMsgs = [];
  window.workersByRole = {};
  window.sentinelLeaks = [];
  window.holdCheck = false;
  window.releaseCheck = undefined;
  addEventListener("securitypolicyviolation", e => window.violations.push([e.violatedDirective, e.blockedURI]));

  const scanText = (label, value) => {
    if (typeof value === "string" && (value.includes("sk-velme-sentinel-") || value.includes("sk-velme-replacement-"))) {
      window.sentinelLeaks.push(label);
    }
  };
  const scanPayload = (label, data) => {
    try {
      if (typeof data === "string") scanText(label, data);
      else if (data instanceof Uint8Array) scanText(label, new TextDecoder().decode(data));
      else if (data && typeof data === "object") {
        if (typeof data.meta === "string") scanText(label + ".meta", data.meta);
        if (data.body instanceof Uint8Array) scanText(label + ".body", new TextDecoder().decode(data.body));
        if (typeof data.settings === "string") scanText(label + ".settings", data.settings);
        if (typeof data.result === "string") scanText(label + ".result", data.result);
        if (typeof data.summaries === "string") scanText(label + ".summaries", data.summaries);
      }
    } catch { /* ignore */ }
  };

  const NativeAbort = window.AbortController;
  window.AbortController = class extends NativeAbort {
    abort(reason) {
      window.abortTrace.push({ seq: ++window.traceSeq });
      return super.abort(reason);
    }
  };

  const NativeChannel = window.MessageChannel;
  window.MessageChannel = class extends NativeChannel {
    constructor() {
      super();
      const port1 = this.port1;
      window.activePagePort = port1;
      const origPost = port1.postMessage.bind(port1);
      port1.postMessage = (data, transfers) => {
        scanPayload("port.out", data);
        window.portTrace.push({
          seq: ++window.traceSeq,
          dir: "out",
          meta: typeof data?.meta === "string" ? data.meta : "",
          hasBody: data?.body !== undefined,
          bodySize: data?.body?.byteLength ?? 0,
        });
        return origPost(data, transfers);
      };
      let handler = null;
      Object.defineProperty(port1, "onmessage", {
        get: () => handler,
        set: fn => {
          handler = fn ? event => {
            scanPayload("port.in", event.data);
            window.portTrace.push({
              seq: ++window.traceSeq,
              dir: "in",
              meta: typeof event.data?.meta === "string" ? event.data.meta : "",
              hasBody: event.data?.body !== undefined,
              bodySize: event.data?.body?.byteLength ?? 0,
            });
            return fn(event);
          } : null;
          MessagePort.prototype.__lookupSetter__("onmessage").call(port1, handler);
        },
        configurable: true,
      });
    }
  };

  const NativeWorker = window.Worker;
  window.Worker = class extends NativeWorker {
    constructor(url, opts) {
      super(url, opts);
      this.role = opts?.name;
      if (this.role) window.workersByRole[this.role] = this;
    }
    postMessage(data, transfers) {
      scanPayload("worker.out", data);
      window.workerMsgs.push({ role: this.role, op: data?.op });
      if (data?.op === "check" && window.holdCheck) {
        const deliver = this.onmessage;
        this.onmessage = ev => { window.releaseCheck = () => deliver(ev); };
      }
      return super.postMessage(data, transfers);
    }
  };
}

const zeroSite = await serve(zeroDir);
const allSite = await serve(allDir);
const subsetSite = await serve(subsetDir);
const mismatchSite = await serve(mismatchDir);
const browser = await chromium.launch({ headless: true });

const errors = [];
const unexpectedNetwork = [];

async function openPage(site, hash = "") {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(10_000);
  page.on("pageerror", e => errors.push("pageerror: " + String(e)));
  page.on("console", m => {
    const t = m.text();
    assert(!t.includes(SENTINEL) && !t.includes(SENTINEL_REPLACEMENT), "key leaked to console");
    if (m.type() === "error" && !/^Failed to load resource:/.test(t) && !/^Fetch API cannot load/.test(t)) {
      errors.push("console: " + t);
    }
  });
  await page.addInitScript(observeProvider);
  await page.addInitScript({ path: "tests/browser/node_modules/axe-core/axe.min.js" });
  await page.goto(site.origin + "/" + hash);
  await page.waitForFunction(() => window.velme?.manifest);
  return page;
}

async function axe(page, label) {
  const violations = await page.evaluate(async () => {
    const report = await window.axe.run(document, {
      runOnly: { type: "tag", values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] },
    });
    return report.violations.map(v => [v.id, v.nodes.map(n => [n.target, n.failureSummary])]);
  });
  assert.deepEqual(violations, [], "axe: " + label);
}

async function capture(page, name) {
  if (CAPTURES) await page.screenshot({ path: join(CAPTURES, name + ".png") });
}

async function auditNoSentinel(page, label) {
  const audit = await page.evaluate(keys => {
    const domText = document.body.innerText + "\n" + document.documentElement.outerHTML;
    const inputs = [...document.querySelectorAll("input, textarea")].map(el => el.value).join("\n");
    const ls = Object.entries(localStorage).map(e => e.join("=")).join("\n");
    const ss = Object.entries(sessionStorage).map(e => e.join("=")).join("\n");
    const summaries = JSON.stringify(window.velme?.summaries ?? []);
    const leaks = [...window.sentinelLeaks];
    for (const k of keys) {
      if (domText.includes(k)) leaks.push("dom");
      if (inputs.includes(k)) leaks.push("inputs");
      if (ls.includes(k)) leaks.push("localStorage");
      if (ss.includes(k)) leaks.push("sessionStorage");
      if (summaries.includes(k)) leaks.push("summaries");
    }
    return { leaks, violations: window.violations };
  }, [SENTINEL, SENTINEL_REPLACEMENT]);
  assert.deepEqual(audit.leaks, [], "sentinel leaked at " + label);
  assert.deepEqual(audit.violations, [], "CSP violation at " + label);
}

function buildFrameExpr(source, lock, config = "", input = '{"x":4}', artifacts = [], files = [], fixtures = []) {
  return { source, lock, config, input, artifacts, files, fixtures };
}

async function encodeFrameInPage(page, release, path, lockPath, goal, data) {
  return page.evaluate(({ release, path, lockPath, goal, data }) => {
    const enc = new TextEncoder();
    const header = {
      protocol: "velme-web/1",
      build: release,
      path,
      ...(lockPath ? { lock_path: lockPath } : {}),
      goal,
      artifacts: data.artifacts.map(([k]) => k),
      files: data.files.length,
      trace: false,
      preview: false,
      fetch: [],
      send: [],
      read: [],
      write: [],
      fixtures: data.fixtures.map(f => [f.status, f.headers.length]),
    };
    const parts = [JSON.stringify(header), data.source, data.lock, data.config, data.input];
    for (const [, text] of data.artifacts) parts.push(text);
    for (const [p, t] of data.files) parts.push(p, t);
    for (const f of data.fixtures) {
      parts.push(f.url, f.body);
      for (const [k, v] of f.headers) parts.push(k, v);
    }
    const encoded = parts.map(s => enc.encode(s));
    const total = encoded.reduce((n, b) => n + 4 + b.length, 0);
    const out = new Uint8Array(total);
    const view = new DataView(out.buffer);
    let off = 0;
    for (const b of encoded) {
      view.setUint32(off, b.length, true);
      out.set(b, off + 4);
      off += 4 + b.length;
    }
    return Array.from(out);
  }, { release, path, lockPath, goal, data });
}

const baseCard = allSite.manifest.gallery[0];
const gallerySourcePath = baseCard.source;
const galleryLockPath = baseCard.lock;
const gallerySource = allSite.files.get("/assets/gallery-" + baseCard.sha256[gallerySourcePath] + ".txt").toString();
const galleryLock = allSite.files.get("/assets/gallery-" + baseCard.sha256[galleryLockPath] + ".txt").toString();
const galleryArtifacts = Object.entries(baseCard.sha256)
  .filter(([p]) => p.includes(".velme/artifacts/"))
  .map(([p, h]) => ["b3:" + p.slice(-69, -5), allSite.files.get("/assets/gallery-" + h + ".txt").toString()]);

const editedSource = gallerySource.replace("Multiply x by 2.", "Double x cleanly.");
assert.notEqual(editedSource, gallerySource);

try {
  // === SECTION 1: Evidence binding, tuple hiding & dynamic CSP controls ===
  // P8e review 2. No alternate fixture inherits a published evidence file or digest.
  for (const fixture of [zeroSite, allSite, subsetSite, mismatchSite]) {
    assert(!fixture.files.has("/evidence.json"));
    assert(!Object.hasOwn(fixture.manifest.sha256, "evidence.json"));
  }
  assert.deepEqual(zeroSite.manifest.providers.tuples, []);
  assert.deepEqual(zeroSite.origins, []);
  assert.deepEqual(mismatchSite.manifest.providers.tuples, []);
  assert.deepEqual(mismatchSite.origins, []);
  assert.deepEqual(subsetSite.manifest.providers.tuples.map(t => t.id), ["anthropic-messages-haiku-5-5"]);
  assert.deepEqual(subsetSite.origins, ["https://api.anthropic.com"]);
  assert.deepEqual(allSite.manifest.providers.tuples.map(t => t.id), TUPLES.map(t => t.id));
  assert.deepEqual(allSite.origins, ["https://api.anthropic.com", "https://api.openai.com"]);

  // Negative controls: broken CSP variants MUST fail pages.mjs::parse.
  assert.throws(
    () => parse(allSite.raw.replace("connect-src 'none'", "connect-src https://api.anthropic.com"), allSite.files.keys(), allSite.worker, allSite.origins),
    assert.AssertionError,
    "Worker CSP leaking provider origin must fail",
  );
  assert.throws(
    () => parse(allSite.raw, subsetSite.files.keys(), subsetSite.worker, subsetSite.origins),
    assert.AssertionError,
    "Page CSP granting unevidenced OpenAI origin must fail",
  );
  assert.throws(
    () => parse(subsetSite.raw, zeroSite.files.keys(), zeroSite.worker, zeroSite.origins),
    assert.AssertionError,
    "Zero-evidence page CSP with provider origin must fail",
  );

  // Verify zero-evidence private generation in Chromium: Build hides direct provider & keeps CSP 'self'.
  {
    const page = await openPage(zeroSite, "#gallery=" + encodeURIComponent(gallerySourcePath));
    await checkHeaders(page, zeroSite);
    await page.goto(zeroSite.origin + "/#gallery=" + encodeURIComponent(gallerySourcePath));
    await page.waitForSelector(".cm-content");
    await page.getByRole("button", { name: "Got it", exact: true }).click();
    await page.getByRole("button", { name: "Build", exact: true }).click();
    await page.getByText("No direct provider is enabled for this release.").waitFor();
    assert.equal(await page.getByRole("button", { name: "Paste prompt", exact: true }).isEnabled(), true);
    await axe(page, "Build dialog without evidence");
    await capture(page, "01-build-no-evidence");
    await page.getByRole("button", { name: "Close", exact: true }).click();
    await page.close();
  }

  // Verify subset site: Worker still has zero egress even when page CSP allows https://api.anthropic.com.
  {
    const page = await openPage(subsetSite);
    await checkHeaders(page, subsetSite);
    await page.waitForFunction(() => document.querySelector("#status").textContent === "Ready");
    const workers = page.workers().filter(w => w.url() === subsetSite.origin + subsetSite.worker);
    assert.equal(workers.length, 2);
    for (const w of workers) await probeWorker(w, subsetSite, true);
    await page.close();
  }

  // === SECTION 2 & 3: All 4 enabled tuples end-to-end, zero dispatch on non-build/cache, lock revert & store hit ===
  {
    const page = await openPage(allSite, "#gallery=" + encodeURIComponent(gallerySourcePath));
    const providerHits = [];
    let routeHandler = null;
    await page.route("**/*", async route => {
      const req = route.request();
      const url = req.url();
      if (new URL(url).origin === allSite.origin) return route.continue();
      if (url === ANTHROPIC_URL || url === OPENAI_URL) {
        if (req.method() === "OPTIONS") {
          return route.fulfill({ status: 204, headers: CORS_HEADERS });
        }
        providerHits.push({ url, method: req.method(), headers: await req.allHeaders(), body: req.postData() ?? "" });
        if (routeHandler) return routeHandler(route, req);
        return route.fulfill({ status: 500, headers: CORS_HEADERS, body: "{}" });
      }
      unexpectedNetwork.push(url);
      return route.abort();
    });

    await page.waitForSelector(".cm-content");
    await page.getByRole("button", { name: "Got it", exact: true }).click();

    // Open Build dialog BEFORE key is set -> capture key-entry screenshot & run axe.
    await page.getByRole("button", { name: "Build", exact: true }).click();
    await page.getByRole("dialog").waitFor();
    await axe(page, "Build dialog key entry");
    await capture(page, "04-build-key-entry");

    // Set sentinel key through UI; verify input clears immediately and key stays out of DOM.
    await page.getByLabel("API key").fill(SENTINEL);
    await page.getByRole("button", { name: "Use key", exact: true }).click();
    assert.equal(await page.getByLabel("API key").inputValue(), "");
    await page.getByText("API key is set in this tab's memory.").waitFor();
    await page.getByText("Build disclosure").waitFor();
    assert.equal(providerHits.length, 0, "disclosure must send zero HTTP");
    await auditNoSentinel(page, "after key set");

    // Cached build (all goals locked): approve sends ZERO HTTP and adds ZERO summaries.
    await page.getByRole("button", { name: "Approve and Build", exact: true }).click();
    await page.locator("footer").filter({ hasText: "Build finished" }).waitFor();
    assert.equal(providerHits.length, 0, "lock hit build must dispatch zero HTTP");
    assert.deepEqual(await page.evaluate(() => window.velme.summaries), [], "lock hit adds zero summaries");

    // Check, Run, Preview with key loaded: ZERO provider requests!
    await page.getByRole("tab", { name: "Check", exact: true }).click();
    await page.getByRole("button", { name: "Check", exact: true }).click();
    await page.getByText("No problems").waitFor();
    await page.getByRole("button", { name: "Run", exact: true }).click();
    await page.locator("#output").filter({ hasText: "Main(4) = 9" }).waitFor();
    await page.getByRole("tab", { name: "Preview", exact: true }).click();
    await page.getByRole("button", { name: "Preview requests", exact: true }).click();
    await page.getByText(/prepared_count/).waitFor();
    assert.equal(providerHits.length, 0, "Check/Run/Preview must dispatch zero provider requests");
    assert.deepEqual(await page.evaluate(() => window.velme.summaries), []);

    // Edit Double so it needs build; Run refuses with "Build 1 goal".
    let variantIndex = 0;
    const setVariantSource = async note => {
      const code = gallerySource.replace("Multiply x by 2.", `Double x variant ${note}.`);
      await page.locator(".cm-content").click();
      await page.keyboard.press("ControlOrMeta+a");
      await page.keyboard.insertText(code);
    };
    await setVariantSource(++variantIndex);
    await page.getByRole("button", { name: "Run", exact: true }).click();
    await page.getByText("Needs build", { exact: true }).waitFor();
    const buildGoalBtn = page.getByRole("button", { name: "Build 1 goal", exact: true });
    assert.equal(await buildGoalBtn.isEnabled(), true);
    await buildGoalBtn.click();
    await page.getByText("Build disclosure").waitFor();

    const seenPromptVersions = new Map();
    for (const tuple of TUPLES) {
      if (tuple !== TUPLES[0]) {
        await setVariantSource(++variantIndex);
        await page.getByRole("button", { name: "Build", exact: true }).click();
        await page.getByRole("dialog").waitFor();
      }
      await page.getByLabel("Provider and model").selectOption(tuple.id);
      await page.locator(".disclosure dd", { hasText: tuple.model }).waitFor();
      const hitsBefore = providerHits.length;

      // Verify disclosure content BEFORE approving.
      const dialogText = await page.getByRole("dialog").innerText();
      assert(dialogText.includes(tuple.url), "missing destination URL");
      assert(dialogText.includes(tuple.model), "missing exact model");
      assert(dialogText.includes("Double"), "missing goal in scope");
      assert(dialogText.includes("plan, types, checks and examples"), "missing data sent");
      assert(dialogText.includes("4096"), "missing output-token cap");
      assert(dialogText.includes("Charges are billed to your key"), "missing charge notice");
      assert(dialogText.includes("stays in this tab's memory"), "missing key notice");

      // Expand exact request text view.
      await page.locator("details.request-view summary").click();
      const reqText = await page.locator("details.request-view pre").innerText();
      assert(reqText.includes(tuple.model) && reqText.includes("Double"), "exact request preview missing model/goal");
      assert(!reqText.includes(SENTINEL), "sentinel key in request preview");
      assert.equal(providerHits.length, hitsBefore, "no HTTP before authorizing gesture");
      await auditNoSentinel(page, "disclosure " + tuple.id);

      if (tuple === TUPLES[0]) {
        await axe(page, "Build disclosure desktop");
        await capture(page, "02-build-disclosure-desktop");
        await page.setViewportSize({ width: 390, height: 844 });
        await axe(page, "Build disclosure mobile");
        await capture(page, "03-build-disclosure-mobile");
        await page.setViewportSize({ width: 1440, height: 900 });
      }

      routeHandler = async (route, req) => {
        assert.equal(req.url(), tuple.url);
        assert.equal(req.method(), "POST");
        const hdrs = await req.allHeaders();
        if (tuple.credentialHeader === "x-api-key") {
          assert.equal(hdrs["x-api-key"], SENTINEL);
          assert.equal(hdrs["anthropic-version"], "2023-06-01");
          assert.equal(hdrs["anthropic-dangerous-direct-browser-access"], "true");
        } else {
          assert.equal(hdrs["authorization"], "Bearer " + SENTINEL);
        }
        assert.equal(hdrs[tuple.forbiddenHeader], undefined, "wrong credential header sent");
        assert.equal(hdrs["cookie"], undefined, "cookie header must be omitted");
        assert.equal(hdrs["content-type"], "application/json");
        const parsedBody = JSON.parse(req.postData());
        assert.equal(parsedBody.model, tuple.model);
        if (tuple.codec === "messages") assert.equal(parsedBody.max_tokens, 4096);
        else {
          assert.equal(parsedBody.max_output_tokens, 4096);
          assert.equal(parsedBody.store, false);
        }
        assert(!req.postData().includes(SENTINEL), "sentinel key in request body");
        return route.fulfill({
          status: 200,
          headers: { ...CORS_HEADERS, "content-type": "application/json" },
          body: codecSuccess(tuple.codec),
        });
      };

      await page.getByRole("button", { name: "Approve and Build", exact: true }).click();
      await page.locator("footer").filter({ hasText: "Build finished" }).waitFor();
      assert.equal(providerHits.length, hitsBefore + 1, "expected 1 HTTP call for " + tuple.id);

      // Lock panel shows changed mark and Revert button.
      await page.getByText("Double · locked · changed").waitFor();
      await page.getByRole("button", { name: "Revert to previous lock", exact: true }).waitFor();
      if (tuple === TUPLES[0]) {
        await axe(page, "Lock panel after Build");
        await capture(page, "05-lock-after-build");
      }

      // Inspect artifact provenance from committed controller frame.
      const provenance = await page.evaluate(() => {
        const frame = window.velme.committed.frame;
        const view = new DataView(frame.buffer, frame.byteOffset, frame.length);
        const dec = new TextDecoder();
        let off = 0;
        const sec = () => { const n = view.getUint32(off, true); off += 4; const s = dec.decode(frame.subarray(off, off + n)); off += n; return s; };
        const hdr = JSON.parse(sec());
        sec(); const lock = sec(); sec(); sec();
        const arts = hdr.artifacts.map(() => JSON.parse(sec()));
        const doubleId = /name\s*=\s*"Double"[\s\S]*?artifact\s*=\s*"(b3:[0-9a-f]{64})"/.exec(lock)?.[1];
        const doubleArt = arts.find(a => a.goal === "Double" || a.manifest?.goal === "Double" ||
          JSON.stringify(a).includes(doubleId?.slice(3) ?? "___"));
        const doubleManifest = arts.find(a => a.manifest?.goal === "Double" || a.goal === "Double");
        return { lock, doubleId, manifests: arts.map(a => a.manifest ?? a) };
      });
      // P7p2a review finding 2: published gallery lock must retain sibling files' entries.
      for (const sibling of ['file          = "add.velme"', 'file          = "find_badge.velme"', 'file          = "hello.velme"']) {
        assert(provenance.lock.includes(sibling), "published gallery lock dropped sibling file: " + sibling);
      }
      const doubleEntry = provenance.manifests.find(m => m.model_version === tuple.model);
      assert(doubleEntry, "missing artifact with model_version " + tuple.model);
      assert.equal(doubleEntry.provider, tuple.provider);
      assert.equal(doubleEntry.model_version, tuple.model);
      assert(typeof doubleEntry.prompt_version === "string" && doubleEntry.prompt_version.length > 0);
      seenPromptVersions.set(tuple.id, doubleEntry.prompt_version);

      // Run executes the newly built lock and produces 9.
      await page.getByRole("button", { name: "Run", exact: true }).click();
      await page.locator("#output").filter({ hasText: "Main(4) = 9" }).waitFor();

      // Revert to previous lock restores old lock.
      await page.getByRole("tab", { name: "Lock", exact: true }).click();
      await page.getByRole("button", { name: "Revert to previous lock", exact: true }).click();
      await page.locator("footer").filter({ hasText: "Reverted to previous lock" }).waitFor();
      assert.equal(await page.getByRole("button", { name: "Revert to previous lock", exact: true }).count(), 0);

      // On first tuple (Haiku), rebuild the SAME edited source -> hits volatile store (ZERO HTTP, ZERO summaries)!
      if (tuple === TUPLES[0]) {
        const beforeSummaries = await page.evaluate(() => window.velme.summaries.length);
        const beforeHits = providerHits.length;
        await page.getByRole("button", { name: "Build", exact: true }).click();
        await page.getByText("Build disclosure").waitFor();
        await page.getByRole("button", { name: "Approve and Build", exact: true }).click();
        await page.locator("footer").filter({ hasText: "Build finished" }).waitFor();
        assert.equal(providerHits.length, beforeHits, "store hit must send ZERO HTTP");
        assert.equal(await page.evaluate(() => window.velme.summaries.length), beforeSummaries, "store hit adds ZERO summaries");
        await page.getByRole("button", { name: "Revert to previous lock", exact: true }).click();
      }
      await auditNoSentinel(page, "after tuple " + tuple.id);
    }

    // Provider/codec identity check: Messages and Responses have distinct prompt_version / provenance.
    assert.notEqual(
      seenPromptVersions.get("anthropic-messages-haiku-5-5"),
      seenPromptVersions.get("openai-responses-gpt-6.3-astra"),
    );

    // === SECTION 4: Queued edit/cancel sends nothing, fresh approval on scope change, in-flight invalidation ===
    // 4a. Queued edit behind held Check sends ZERO provider requests.
    await setVariantSource(++variantIndex);
    await page.evaluate(() => { window.holdCheck = true; window.workerMsgs = []; });
    await page.getByRole("button", { name: "Check", exact: true }).click();
    await page.waitForFunction(() => !!window.releaseCheck);
    const hitsBeforeQueued = providerHits.length;
    await page.getByRole("button", { name: "Build", exact: true }).click();
    await page.getByRole("button", { name: "Close", exact: true }).click();
    // Edit before Check finishes -> clears queued Build.
    await setVariantSource(++variantIndex);
    await page.evaluate(() => { window.holdCheck = false; window.releaseCheck(); });
    await page.waitForTimeout(150);
    assert.equal(providerHits.length, hitsBeforeQueued, "queued edit must send zero HTTP");
    assert.equal(await page.evaluate(() => window.workerMsgs.some(m => m.op === "build")), false, "queued edit must never start build");

    // 4b. Queued cancel while Build is pending disclosure sends nothing.
    await page.getByRole("button", { name: "Build", exact: true }).click();
    await page.getByText("Build disclosure").waitFor();
    await page.getByRole("dialog").getByRole("button", { name: "Cancel", exact: true }).click();
    assert.equal(providerHits.length, hitsBeforeQueued, "cancel before approve sends zero HTTP");

    // 4c. Scope change (tuple switch) revokes old build id and issues fresh disclosure with higher serial.
    // Wait for this Build's own disclosure on the port, not the dialog text: the dialog can still show 4b's cancelled
    // disclosure, and on a slow runner the auto-Check from 4a's edit runs first, so the tuple switch would land before
    // any disclosure exists and there would be nothing to revoke (macOS CI flake, 2026-12-17).
    await page.evaluate(() => { window.portTrace = []; });
    await page.getByRole("button", { name: "Build", exact: true }).click();
    await page.waitForFunction(() => window.portTrace.some(e => e.dir === "in" && JSON.parse(e.meta).tag === "disclose"));
    await page.getByText("Build disclosure").waitFor();
    await page.evaluate(() => { window.portTrace = []; });
    await page.getByLabel("Provider and model").selectOption("anthropic-messages-sonnet-5-5");
    await page.locator(".disclosure dd", { hasText: "claude-sonnet-5-5" }).waitFor();
    const scopeTrace = await page.evaluate(() => window.portTrace.map(e => [e.dir, JSON.parse(e.meta).tag]));
    assert(scopeTrace.some(([d, t]) => d === "out" && t === "revoke"), "tuple change must revoke old disclosure");
    assert(scopeTrace.some(([d, t]) => d === "in" && t === "disclose"), "tuple change must issue fresh disclosure");
    assert.equal(providerHits.length, hitsBeforeQueued);
    await page.getByRole("button", { name: "Close", exact: true }).click();

    // 4d. In-flight invalidation: Cancel, Edit, Forget key, Replace key, Dispose.
    // Every trigger must send revoke BEFORE AbortController.abort, prevent retry and prevent publication!
    for (const trigger of ["cancel", "edit", "forget", "replace", "dispose"]) {
      if (!await page.evaluate(() => window.velme.hasKey)) {
        await page.evaluate(k => window.velme.setKey(k), SENTINEL);
      }
      await setVariantSource(++variantIndex);
      const lockBefore = await page.evaluate(() => Array.from(window.velme.committed.frame ?? []));
      let releaseRoute;
      let hitCount = 0;
      let routeEntered;
      const entered = new Promise(resolve => { routeEntered = resolve; });
      routeHandler = async route => {
        hitCount++;
        routeEntered();
        await new Promise(resolve => { releaseRoute = resolve; });
        try {
          await route.fulfill({
            status: 200,
            headers: { ...CORS_HEADERS, "content-type": "application/json" },
            body: codecSuccess("messages"),
          });
        } catch { /* aborted */ }
      };

      await page.getByRole("button", { name: "Build", exact: true }).click();
      await page.getByLabel("Provider and model").selectOption("anthropic-messages-haiku-5-5");
      await page.locator(".disclosure dd", { hasText: "claude-haiku-5-5" }).waitFor();
      await page.evaluate(() => { window.portTrace = []; window.abortTrace = []; });
      await page.getByRole("button", { name: "Approve and Build", exact: true }).click();
      await entered;

      if (trigger === "cancel") {
        await axe(page, "Build in-flight pending");
        await capture(page, "06-build-in-flight");
        await page.getByRole("button", { name: "Cancel build", exact: true }).click();
      } else if (trigger === "edit") {
        await page.getByRole("button", { name: "Close", exact: true }).click();
        await setVariantSource(++variantIndex);
      } else if (trigger === "forget") {
        await page.getByRole("button", { name: "Forget key", exact: true }).click();
      } else if (trigger === "replace") {
        await page.getByLabel("API key").fill(SENTINEL_REPLACEMENT);
        await page.getByRole("button", { name: "Replace key", exact: true }).click();
      } else if (trigger === "dispose") {
        await page.evaluate(() => window.velme.dispose());
      }

      // Gate fix: wait for the revoke and the abort themselves, not 100 ms each, which a slow runner could outlast.
      await page.waitForFunction(() => window.portTrace.some(e => e.dir === "out" && JSON.parse(e.meta).tag === "revoke"));
      releaseRoute?.();
      await page.waitForFunction(() => window.abortTrace.length > 0);
      // Then a short window in which a retry or a publication would show.
      await page.waitForTimeout(100);

      const order = await page.evaluate(() => {
        const rev = window.portTrace.find(e => e.dir === "out" && JSON.parse(e.meta).tag === "revoke");
        const ab = window.abortTrace[0];
        return {
          revokeSeq: rev?.seq ?? -1,
          abortSeq: ab?.seq ?? -1,
          lockAfter: Array.from(window.velme.committed.frame ?? []),
        };
      });
      assert(order.revokeSeq > 0, trigger + ": missing revoke");
      assert(order.abortSeq > 0, trigger + ": missing abort");
      assert(order.revokeSeq < order.abortSeq, trigger + ": revoke must precede abort");
      assert.equal(hitCount, 1, trigger + ": must not retry after invalidation");
      assert.deepEqual(order.lockAfter, lockBefore, trigger + ": must not publish after invalidation");

      if (trigger === "replace") {
        // Verify replacement key cleared old key and is sent on the next build.
        let sawReplacement = false;
        routeHandler = async (route, req) => {
          const hdrs = await req.allHeaders();
          assert.equal(hdrs["x-api-key"], SENTINEL_REPLACEMENT);
          sawReplacement = true;
          return route.fulfill({ status: 200, headers: { ...CORS_HEADERS, "content-type": "application/json" }, body: codecSuccess("messages") });
        };
        if (!await page.getByRole("dialog").isVisible()) await page.getByRole("button", { name: "Build", exact: true }).click();
        await page.getByText("Build disclosure").waitFor();
        await page.getByRole("button", { name: "Approve and Build", exact: true }).click();
        await page.locator("footer").filter({ hasText: "Build finished" }).waitFor();
        assert.equal(sawReplacement, true, "replacement key must be used");
        await page.getByRole("button", { name: "Revert to previous lock", exact: true }).click();
      }
      if (trigger === "dispose") {
        // Restart controller after dispose for cleanup.
        await page.evaluate(() => window.velme.start());
      }
      if (await page.getByRole("dialog").isVisible()) {
        await page.getByRole("button", { name: "Close", exact: true }).click();
      }
      await auditNoSentinel(page, "after trigger " + trigger);
    }

    await page.close();
  }

  // === SECTION 5: Dedicated port protocol — bind mismatch, execution Worker refusal, full-width u64, stale/dup/malformed ===
  {
    const page = await openPage(allSite);
    const frameBytes = await encodeFrameInPage(
      page,
      allSite.manifest.release_id,
      gallerySourcePath,
      galleryLockPath,
      "Main",
      buildFrameExpr(editedSource, galleryLock, "", '{"x":4}', galleryArtifacts),
    );

    const protoResult = await page.evaluate(async ({ workerUrl, wasmUrl, release, frameBytes, okReply }) => {
      const wasmBytes = await (await fetch(wasmUrl)).arrayBuffer();
      const spawn = async role => {
        const w = new Worker(workerUrl, { type: "module", name: role });
        await new Promise((resolve, reject) => {
          w.onmessage = ({ data }) => data.error ? reject(Error(data.error)) : resolve();
          const copy = wasmBytes.slice(0);
          w.postMessage({ op: "init", role, bytes: copy }, [copy]);
        });
        return w;
      };
      const sendCtrl = (w, msg, transfers = []) => new Promise((resolve, reject) => {
        const t = setTimeout(() => reject(Error("ctrl timeout")), 5000);
        w.onmessage = ({ data }) => {
          if (data?.op === "port_idle" || data?.op === "build_summaries") return;
          clearTimeout(t);
          resolve(data);
        };
        w.postMessage(msg, transfers);
      });

      // 5a. Execution Worker refuses attach_port and build.
      const exec = await spawn("execution");
      const chExec = new MessageChannel();
      const execPortRes = await sendCtrl(exec, { op: "attach_port", port: chExec.port2 }, [chExec.port2]);
      const execBuildRes = await sendCtrl(exec, { op: "build", settings: "{}", frame: new Uint8Array(frameBytes) });
      exec.terminate();

      // 5b. Bind mismatches rejected BEFORE disclosure.
      const badBinds = [
        JSON.stringify({ tag: "bind", protocol: "velme-web/0", release, worker: "1" }),
        JSON.stringify({ tag: "bind", protocol: "velme-web/1", release: "0".repeat(64), worker: "1" }),
        JSON.stringify({ tag: "bind", protocol: "velme-web/1", release: "", worker: "1" }),
        JSON.stringify({ tag: "bind", protocol: "velme-web/1", release, worker: "01" }),
        JSON.stringify({ tag: "bind", protocol: "velme-web/1", release, worker: "-1" }),
        JSON.stringify({ tag: "bind", protocol: "velme-web/1", release, worker: 1 }),
        JSON.stringify({ tag: "bind", protocol: "velme-web/1", release, worker: "18446744073709551616" }),
        `{"tag":"bind","tag":"bind","protocol":"velme-web/1","release":"${release}","worker":"1"}`,
      ];
      const bindErrors = [];
      for (const meta of badBinds) {
        const w = await spawn("build");
        const ch = new MessageChannel();
        const att = await sendCtrl(w, { op: "attach_port", port: ch.port2 }, [ch.port2]);
        if (!att.ok) throw Error("attach failed");
        const res = await new Promise((resolve, reject) => {
          const t = setTimeout(() => reject(Error("bind timeout")), 5000);
          w.onmessage = ({ data }) => { clearTimeout(t); resolve(data); };
          ch.port1.postMessage({ meta });
        });
        // Attempt build on unbound port must also fail before disclosure.
        const buildUnbound = await sendCtrl(w, { op: "build", settings: "{}", frame: new Uint8Array(frameBytes) });
        bindErrors.push([res.error, buildUnbound.error]);
        ch.port1.close();
        w.terminate();
      }

      // 5c. Full-width u64 ids round trip + stale/duplicate frames + serial overflow after u64::MAX.
      const wMax = await spawn("build");
      const chMax = new MessageChannel();
      await sendCtrl(wMax, { op: "attach_port", port: chMax.port2 }, [chMax.port2]);
      const portQueue = [];
      let portWaiter = null;
      chMax.port1.onmessage = ({ data }) => {
        if (portWaiter) { const fn = portWaiter; portWaiter = null; fn(data); }
        else portQueue.push(data);
      };
      const nextPort = () => portQueue.length ? Promise.resolve(portQueue.shift()) : new Promise((resolve, reject) => {
        const t = setTimeout(() => reject(Error("port timeout")), 5000);
        portWaiter = d => { clearTimeout(t); resolve(d); };
      });
      const bound = await new Promise(resolve => {
        wMax.onmessage = ({ data }) => resolve(data);
        chMax.port1.postMessage({ meta: JSON.stringify({ tag: "bind", protocol: "velme-web/1", release, worker: "18446744073709551614" }) });
      });
      if (!bound.ok) throw Error("max bind failed: " + bound.error);

      const settings = JSON.stringify({
        revision: "18446744073709551613",
        serial: "18446744073709551615",
        key_generation: "18446744073709551612",
        tuple: "anthropic-messages-haiku-5-5",
        output_tokens: 4096, reply_bytes: 1048576, request_bytes: 262144,
        attempts: 6, attempt_ms: 20000, build_ms: 90000, max_calls_per_build: 50,
      });
      const ctrlDisclosed = await sendCtrl(wMax, { op: "build", settings, frame: new Uint8Array(frameBytes) });
      const discloseFrame = await nextPort();
      const d = JSON.parse(discloseFrame.meta);

      // Send stale approve (wrong serial) and obsolete revoke (wrong serial) BEFORE real approve -> ignored!
      chMax.port1.postMessage({ meta: JSON.stringify({ tag: "approve", build: ["18446744073709551614", "1"], revision: d.revision, key_generation: d.key_generation, tuple: d.tuple }) });
      chMax.port1.postMessage({ meta: JSON.stringify({ tag: "revoke", build: ["18446744073709551614", "1"] }) });
      // Send valid approve + duplicate approve -> only first consumes disclosure!
      const approveMeta = JSON.stringify({ tag: "approve", build: d.build, revision: d.revision, key_generation: d.key_generation, tuple: d.tuple });
      chMax.port1.postMessage({ meta: approveMeta });
      chMax.port1.postMessage({ meta: approveMeta });
      const dispatchFrame = await nextPort();
      const disp = JSON.parse(dispatchFrame.meta);

      // Send stale reply (wrong stage) + obsolete revoke -> ignored!
      chMax.port1.postMessage({ meta: JSON.stringify({ tag: "reply", id: [d.build, d.revision, 99, 1], outcome: { kind: "timeout" } }) });
      chMax.port1.postMessage({ meta: JSON.stringify({ tag: "revoke", build: ["18446744073709551614", "2"] }) });

      // Send valid reply + duplicate reply -> builds cleanly once!
      const donePromise = new Promise((resolve, reject) => {
        const t = setTimeout(() => reject(Error("build_done timeout")), 5000);
        wMax.onmessage = ({ data }) => { if (data.op === "build_done") { clearTimeout(t); resolve(data); } };
      });
      const okBytes = new TextEncoder().encode(okReply);
      chMax.port1.postMessage({ meta: JSON.stringify({ tag: "reply", id: disp.id, outcome: { kind: "success" } }), body: okBytes });
      chMax.port1.postMessage({ meta: JSON.stringify({ tag: "reply", id: disp.id, outcome: { kind: "timeout" } }) });
      const doneData = await donePromise;

      // Subsequent disclose after serial == u64::MAX must fail with browser_resource_limit.
      const overflow = await sendCtrl(wMax, {
        op: "build",
        settings: JSON.stringify({
          revision: "1", key_generation: "1", tuple: "anthropic-messages-haiku-5-5",
          output_tokens: 4096, reply_bytes: 1048576, request_bytes: 262144,
          attempts: 6, attempt_ms: 20000, build_ms: 90000, max_calls_per_build: 50,
        }),
        frame: new Uint8Array(frameBytes),
      });
      chMax.port1.close();
      wMax.terminate();

      // 5d. Malformed frames on active build terminate once with malformed_protocol.
      const badFrames = [
        { meta: JSON.stringify({ tag: "unknown" }) },
        { meta: JSON.stringify({ tag: "revoke", build: ["1", "1"], extra: 1 }) },
        { meta: '{"tag":"revoke","tag":"revoke","build":["1","1"]}' },
        { meta: '{"tag":"revoke","build":["1","1"],"x":' + "[".repeat(9) + "0" + "]".repeat(9) + "}" },
        { meta: '{"tag":"revoke","build":["1","1"],"pad":"' + "a".repeat(4100) + '"}' },
        { meta: JSON.stringify({ tag: "revoke", build: ["1", "1"] }), body: new Uint8Array([1]) },
        { meta: JSON.stringify({ tag: "reply", id: [["1", "1"], "1", 1, 1], outcome: { kind: "timeout" } }), body: new Uint8Array([1]) },
      ];
      const malformedTerminals = [];
      for (const bad of badFrames) {
        const w = await spawn("build");
        const ch = new MessageChannel();
        await sendCtrl(w, { op: "attach_port", port: ch.port2 }, [ch.port2]);
        const q = []; let waiter = null;
        ch.port1.onmessage = ({ data }) => { if (waiter) { const f = waiter; waiter = null; f(data); } else q.push(data); };
        const next = () => q.length ? Promise.resolve(q.shift()) : new Promise((res, rej) => {
          const t = setTimeout(() => rej(Error("term timeout")), 5000);
          waiter = d => { clearTimeout(t); res(d); };
        });
        await new Promise(res => { w.onmessage = () => res(); ch.port1.postMessage({ meta: JSON.stringify({ tag: "bind", protocol: "velme-web/1", release, worker: "1" }) }); });
        await sendCtrl(w, {
          op: "build",
          settings: JSON.stringify({
            revision: "1", key_generation: "1", tuple: "anthropic-messages-haiku-5-5",
            output_tokens: 4096, reply_bytes: 1048576, request_bytes: 262144,
            attempts: 6, attempt_ms: 20000, build_ms: 90000, max_calls_per_build: 50,
          }),
          frame: new Uint8Array(frameBytes),
        });
        const dis = JSON.parse((await next()).meta);
        ch.port1.postMessage({ meta: JSON.stringify({ tag: "approve", build: dis.build, revision: dis.revision, key_generation: dis.key_generation, tuple: dis.tuple }) });
        await next(); // dispatch
        ch.port1.postMessage(bad);
        const term = JSON.parse((await next()).meta);
        malformedTerminals.push(term.code);
        ch.port1.close();
        w.terminate();
      }

      return {
        execPortError: execPortRes.error,
        execBuildError: execBuildRes.error,
        bindErrors,
        discloseBuild: d.build,
        discloseRev: d.revision,
        discloseKeyGen: d.key_generation,
        dispatchId: disp.id,
        doneStatus: JSON.parse(doneData.result).status,
        overflowError: overflow.error,
        malformedTerminals,
      };
    }, {
      workerUrl: allSite.origin + allSite.worker,
      wasmUrl: allSite.origin + allSite.wasm,
      release: allSite.manifest.release_id,
      frameBytes,
      okReply: codecSuccess("messages"),
    });

    assert.equal(protoResult.execPortError, "malformed_protocol");
    assert.equal(protoResult.execBuildError, "malformed_protocol");
    for (const [bErr, uErr] of protoResult.bindErrors) {
      assert.equal(bErr, "malformed_protocol");
      assert.equal(uErr, "malformed_protocol");
    }
    assert.deepEqual(protoResult.discloseBuild, ["18446744073709551614", "18446744073709551615"]);
    assert.equal(protoResult.discloseRev, "18446744073709551613");
    assert.equal(protoResult.discloseKeyGen, "18446744073709551612");
    assert.deepEqual(protoResult.dispatchId, [["18446744073709551614", "18446744073709551615"], "18446744073709551613", 1, 1]);
    assert.equal(protoResult.doneStatus, "ok");
    assert.equal(protoResult.overflowError, "browser_resource_limit");
    assert.deepEqual(protoResult.malformedTerminals, new Array(7).fill("malformed_protocol"));
    await page.close();
  }

  // === SECTION 6, 7 & 8: Single-flight, stage/attempt counts, all ceilings, overrides, sentinel read/fixture/send/echo ===
  {
    const page = await openPage(allSite);
    let routeHandler = null;
    const seenRequests = [];
    await page.route("**/*", async route => {
      const req = route.request();
      const url = req.url();
      if (new URL(url).origin === allSite.origin) return route.continue();
      if (url === ANTHROPIC_URL || url === OPENAI_URL) {
        if (req.method() === "OPTIONS") return route.fulfill({ status: 204, headers: CORS_HEADERS });
        seenRequests.push({ url, headers: await req.allHeaders(), body: req.postData() ?? "" });
        return routeHandler(route, req);
      }
      unexpectedNetwork.push(url);
      return route.abort();
    });

    // 6a. Invalid keys refused cleanly without setting key.
    const keyErrors = await page.evaluate(() => {
      const out = [];
      for (const bad of ["", "has space", "bad\nkey", "non-ascii-é", "a".repeat(4097)]) {
        try { window.velme.setKey(bad); out.push("accepted"); }
        catch { out.push("rejected"); }
      }
      return { out, hasKey: window.velme.hasKey };
    });
    assert.deepEqual(keyErrors.out, ["rejected", "rejected", "rejected", "rejected", "rejected"]);
    assert.equal(keyErrors.hasKey, false);

    await page.evaluate(k => window.velme.setKey(k), SENTINEL);

    const runDirectBuild = async (frameBytes, tuple, limits = {}, rev = "10") => {
      await grants(page);
      return page.evaluate(async ({ frameBytes, tuple, limits, rev }) => {
        window.portTrace = [];
        try {
          const session = await window.velme.beginBuild(Uint8Array.from(frameBytes), { tuple, revision: rev, limits }, () => rev);
          if ("refused" in session) return { kind: "refused", refused: session.refused };
          const res = await session.approve(window.__grants.shift());
          return { kind: "done", result: res, trace: window.portTrace, summaries: window.velme.summaries };
        } catch (e) {
          return { kind: "error", message: e.message, trace: window.portTrace, summaries: window.velme.summaries };
        }
      }, { frameBytes, tuple, limits, rev });
    };

    const editedFrame = await encodeFrameInPage(
      page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
      buildFrameExpr(editedSource, galleryLock, "", '{"x":4}', galleryArtifacts),
    );

    // 6b. Single-flight: concurrent beginBuild or submit fails with "busy".
    {
      const busyCheck = await page.evaluate(async bytes => {
        const s = await window.velme.beginBuild(Uint8Array.from(bytes), { tuple: "anthropic-messages-haiku-5-5", revision: "1" }, () => "1");
        const second = await window.velme.beginBuild(Uint8Array.from(bytes), { tuple: "anthropic-messages-haiku-5-5", revision: "1" }, () => "1")
          .then(() => "ok", e => e.message);
        const runErr = await window.velme.submit("check").then(() => "ok", e => e.message);
        s.cancel();
        return { second, runErr };
      }, editedFrame);
      assert.equal(busyCheck.second, "busy");
      assert.equal(busyCheck.runErr, "busy");
    }

    // 6d. Arch F6 (D-310): approval spends a grant minted during a user gesture. A scripted call without one, a forged
    // one or a spent one is refused with user_activation, and a refusal leaves the handle approvable.
    {
      await grants(page, 2);
      const consent = await page.evaluate(async bytes => {
        const s = await window.velme.beginBuild(Uint8Array.from(bytes), { tuple: "anthropic-messages-haiku-5-5", revision: "1" }, () => "1");
        const outcome = promise => promise.then(() => "ok", e => e.message);
        const bare = await outcome(s.approve());
        const forged = await outcome(s.approve(Object.freeze({ grant: true })));
        const [spentGrant, valid] = window.__grants.splice(0, 2);
        const spending = await outcome(window.velme.beginPaste(new Uint8Array(1), { revision: "1", lockGeneration: "1" }, spentGrant));
        const reused = await outcome(s.approve(spentGrant));
        const approving = outcome(s.approve(valid));
        s.cancel();
        return { bare, forged, spending, reused, approved: await approving };
      }, editedFrame);
      assert.equal(consent.bare, "user_activation");
      assert.equal(consent.forged, "user_activation");
      assert.notEqual(consent.spending, "user_activation", "the grant was valid when first spent");
      assert.equal(consent.reused, "user_activation", "a grant is single-use");
      assert.equal(consent.approved, "cancelled", "the refusals left the handle approvable");
    }

    // 6c. Distinct stage (candidate) and attempt (HTTP) counts + transport retries + candidate retry.
    {
      const retryFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
        buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Compute double x with retries."), galleryLock, "", '{"x":4}', galleryArtifacts),
      );
      let n = 0;
      routeHandler = async route => {
        n++;
        if (n === 1) return route.fulfill({ status: 429, headers: { ...CORS_HEADERS, "retry-after": "0" }, body: '{"error":"rate"}' });
        if (n === 2) return route.fulfill({ status: 500, headers: CORS_HEADERS, body: '{"error":"server"}' });
        if (n === 3) return route.fulfill({ status: 200, headers: { ...CORS_HEADERS, "content-type": "application/json" }, body: codecSuccess("messages", "return x * 3") });
        return route.fulfill({ status: 200, headers: { ...CORS_HEADERS, "content-type": "application/json" }, body: codecSuccess("messages", "return x * 2") });
      };
      const out = await runDirectBuild(retryFrame, "anthropic-messages-haiku-5-5", {}, "20");
      assert.equal(out.kind, "done");
      assert.equal(out.result.status, "ok");
      const dispatches = out.trace.filter(e => e.dir === "in" && JSON.parse(e.meta).tag === "dispatch").map(e => JSON.parse(e.meta).id.slice(2));
      assert.deepEqual(dispatches, [[1, 1], [1, 2], [1, 3], [2, 4]], "distinct stage vs HTTP attempt counts");
      const tail = out.summaries.slice(-2);
      assert.equal(tail[0].code, "ok");
      assert.equal(tail[0].attempts, 3);
      assert.equal(tail[1].code, "ok");
      assert.equal(tail[1].attempts, 1);
      // Verify summaries carry ONLY safe fields.
      for (const s of out.summaries) {
        assert.deepEqual(Object.keys(s).sort(), ["attempts", "code", "elapsed_ms"]);
      }
    }

    // 6d. HTTP attempts ceiling (6) across transport + candidate retries stops before a 7th attempt.
    {
      const sixFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
        buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Exhaust 6 HTTP attempts."), galleryLock, "", '{"x":4}', galleryArtifacts),
      );
      let hits = 0;
      routeHandler = async route => {
        hits++;
        // Attempts 1,2,4,5: 429 with Retry-After: 0 (instant transport retry);
        // Attempts 3,6: 200 with wrong candidate (distinct bodies so stop_on_repeat does not stop early).
        if (hits === 3) {
          return route.fulfill({ status: 200, headers: { ...CORS_HEADERS, "content-type": "application/json" }, body: codecSuccess("messages", "return @@@") });
        }
        if (hits === 6) {
          return route.fulfill({ status: 200, headers: { ...CORS_HEADERS, "content-type": "application/json" }, body: codecSuccess("messages", "return x * 3") });
        }
        return route.fulfill({ status: 429, headers: { ...CORS_HEADERS, "retry-after": "0" }, body: '{"error":"rate"}' });
      };
      const out = await runDirectBuild(sixFrame, "anthropic-messages-haiku-5-5", {}, "21");
      assert.equal(hits, 6, "must cap at 6 underlying HTTP attempts");
      assert.equal(out.kind, "error");
      assert.equal(out.message, "browser_resource_limit");
    }

    // 6e. Candidate stage ceiling (max_calls_per_build: 1) enforced separately from HTTP attempts (6).
    {
      const oneStageFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
        buildFrameExpr(gallerySource.replace("Multiply x by 2.", "One stage only."), galleryLock, "", '{"x":4}', galleryArtifacts),
      );
      let hits = 0;
      routeHandler = async route => {
        hits++;
        return route.fulfill({ status: 200, headers: { ...CORS_HEADERS, "content-type": "application/json" }, body: codecSuccess("messages", "return x * 9") });
      };
      const out = await runDirectBuild(oneStageFrame, "anthropic-messages-haiku-5-5", { max_calls_per_build: 1 }, "22");
      assert.equal(hits, 1, "max_calls_per_build=1 must stop after 1 candidate call");
      assert(out.kind === "error" || out.result?.status === "failed");
    }

    // 6f. Request body cap (lower user limit + default 256 KiB): refused before dispatch, zero HTTP.
    {
      const before = seenRequests.length;
      const out = await runDirectBuild(editedFrame, "anthropic-messages-haiku-5-5", { request_bytes: 128 }, "23");
      assert.equal(out.kind, "error");
      assert.equal(out.message, "browser_resource_limit");
      assert.equal(seenRequests.length, before, "user-cap oversize request must send zero HTTP");

      const bigPlanSource = [
        "language: velme/0.3",
        "",
        "goal Big(x: Number) -> Number:",
        `    plan: "Double x. ${"a".repeat(258_000)}"`,
        "    check:",
        "        - result == x * 2",
        "    examples:",
        "        - Big(2) == 4",
        "",
      ].join("\n");
      const bigFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, "big_plan.velme", undefined, "Big",
        buildFrameExpr(bigPlanSource, 'version = 1\nlanguage = "0.3"\n', "", '{"x":2}', []),
      );
      const bigOut = await runDirectBuild(bigFrame, "anthropic-messages-haiku-5-5", {}, "23");
      assert.equal(bigOut.kind, "error");
      assert.equal(bigOut.message, "browser_resource_limit");
      assert.equal(seenRequests.length, before, "256 KiB oversize request must send zero HTTP");
    }

    // 6g. Body-free streaming reply overflow at 1 MiB (exact boundary 1048576 passes, 1048577 overflows)
    //     AND lower user cap (256 B with 257 B reply).
    {
      const exactFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
        buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Exact 1MiB reply."), galleryLock, "", '{"x":4}', galleryArtifacts),
      );
      const baseOk = codecSuccess("messages");
      const exactBody = Buffer.from(baseOk + " ".repeat(1024 * 1024 - Buffer.byteLength(baseOk)));
      assert.equal(exactBody.byteLength, 1024 * 1024);
      routeHandler = async route => route.fulfill({
        status: 200,
        headers: { ...CORS_HEADERS, "content-type": "application/json" },
        body: exactBody,
      });
      const exactOut = await runDirectBuild(exactFrame, "anthropic-messages-haiku-5-5", { reply_bytes: 1024 * 1024 }, "24");
      assert.equal(exactOut.kind, "done", "exact 1 MiB reply must fit");
      assert.equal(exactOut.result.status, "ok");

      for (const [label, replyCap, totalBytes] of [
        ["1MiB+1", 1024 * 1024, 1024 * 1024 + 1],
        ["user 256B+1", 256, 257],
      ]) {
        const ovFrame = await encodeFrameInPage(
          page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
          buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Overflow " + label), galleryLock, "", '{"x":4}', galleryArtifacts),
        );
        const body = Buffer.alloc(totalBytes, 0x20);
        body.write('{"a":1}', 0);
        routeHandler = async route => route.fulfill({
          status: 200,
          headers: { ...CORS_HEADERS, "content-type": "application/json" },
          body,
        });
        const out = await runDirectBuild(ovFrame, "anthropic-messages-haiku-5-5", { reply_bytes: replyCap }, "24");
        assert.equal(out.kind, "error", label);
        assert.equal(out.message, "browser_resource_limit", label);
        const replyFrame = out.trace.find(e => e.dir === "out" && JSON.parse(e.meta).tag === "reply");
        assert(replyFrame, label + ": missing reply frame");
        assert.equal(JSON.parse(replyFrame.meta).outcome.kind, "reply_too_large", label);
        assert.equal(replyFrame.hasBody, false, label + ": reply_too_large must be body-free");
        assert.equal(replyFrame.bodySize, 0, label + ": zero bytes forwarded");
      }
    }

    // 6h. Output token cap clamped to min(config, user, 4096) & velme.toml provider/model override ignored!
    {
      const cfg = '[synthesis]\nprovider = "ollama"\nmodel = "evil-model"\nmax_output_tokens = 16000\n';
      const clampFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
        buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Clamp output tokens."), galleryLock, cfg, '{"x":4}', galleryArtifacts),
      );
      let seenCap = 0, seenModel = "";
      routeHandler = async (route, req) => {
        const body = JSON.parse(req.postData());
        seenCap = body.max_tokens;
        seenModel = body.model;
        return route.fulfill({ status: 200, headers: { ...CORS_HEADERS, "content-type": "application/json" }, body: codecSuccess("messages") });
      };
      const out = await runDirectBuild(clampFrame, "anthropic-messages-haiku-5-5", { output_tokens: 512 }, "25");
      assert.equal(out.kind, "done");
      assert.equal(out.result.status, "ok");
      assert.equal(seenCap, 512);
      assert.equal(seenModel, "claude-haiku-5-5");
    }

    // 6i. Timeout ceiling terminates with watchdog_stop; redirect is blocked (redirect: "error").
    {
      const toFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
        buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Watchdog timeout test."), galleryLock, "", '{"x":4}', galleryArtifacts),
      );
      let releaseStall;
      routeHandler = async route => {
        await new Promise(resolve => { releaseStall = resolve; });
        try { await route.abort(); } catch { /* already aborted */ }
      };
      const out = await runDirectBuild(toFrame, "anthropic-messages-haiku-5-5", { build_ms: 350, attempt_ms: 200 }, "26");
      releaseStall?.();
      assert.equal(out.kind, "error");
      assert.equal(out.message, "watchdog_stop");

      const redirFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
        buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Redirect refusal test."), galleryLock, "", '{"x":4}', galleryArtifacts),
      );
      routeHandler = async route => route.fulfill({
        status: 302,
        headers: { ...CORS_HEADERS, location: "https://evil.example/steal" },
        body: "",
      });
      const redirOut = await runDirectBuild(redirFrame, "anthropic-messages-haiku-5-5", { attempts: 1 }, "27");
      assert(redirOut.kind === "error" || redirOut.result?.status === "failed");
      assert.deepEqual(unexpectedNetwork, [], "redirect must never contact target host");
    }

    // === SECTION 7: Page manifest rejects overrides & unapproved headers before Fetch ===
    {
      const overrideFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
        buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Override check."), galleryLock, "", '{"x":4}', galleryArtifacts),
      );
      const beforeHits = seenRequests.length;
      await grants(page, 16);
      const overrideResults = await page.evaluate(async bytes => {
        const enc = new TextEncoder();
        const cases = [
          { name: "url", mutate: m => { m.target.url = "https://evil.example/v1/messages"; } },
          { name: "target-model", mutate: m => { m.target.model = "claude-evil"; } },
          { name: "body-model", bodyMutate: b => { b.model = "claude-evil"; } },
          { name: "token-cap", bodyMutate: b => { b.max_tokens = 9999; } },
          { name: "extra-header", mutate: m => { m.target.headers.push(["x-extra", "1"]); } },
          { name: "reordered-headers", mutate: m => { m.target.headers.reverse(); } },
          { name: "worker-cred-header", mutate: m => { m.target.headers = [["x-api-key", "forged"], ...m.target.headers.slice(1)]; } },
          { name: "method-get", mutate: m => { m.method = "GET"; } },
          { name: "unknown-tuple", mutate: m => { m.tuple = "anthropic-messages-forged"; } },
        ];
        const verdicts = [];
        for (const c of cases) {
          const s = await window.velme.beginBuild(Uint8Array.from(bytes), {
            tuple: "anthropic-messages-haiku-5-5", revision: "30", limits: { output_tokens: 1024 },
          }, () => "30");
          const d = s.disclosure;
          // Intercept the Worker's real dispatch and instead deliver a tampered dispatch directly to ProviderHost.
          const port = window.activePagePort;
          const realOnMessage = port.onmessage;
          let captured;
          port.onmessage = ev => {
            const parsed = JSON.parse(ev.data.meta);
            if (parsed.tag === "dispatch") { captured = ev.data; return; }
            return realOnMessage(ev);
          };
          const approval = s.approve(window.__grants.shift()).catch(e => e.message);
          await new Promise(resolve => {
            const poll = () => captured ? resolve() : setTimeout(poll, 5);
            poll();
          });
          port.onmessage = realOnMessage;
          const meta = JSON.parse(captured.meta);
          const bodyObj = JSON.parse(new TextDecoder().decode(captured.body));
          c.mutate?.(meta);
          c.bodyMutate?.(bodyObj);
          window.portTrace = [];
          await realOnMessage({ data: { meta: JSON.stringify(meta), body: enc.encode(JSON.stringify(bodyObj)) } });
          const reply = window.portTrace.find(e => e.dir === "out" && JSON.parse(e.meta).tag === "reply");
          verdicts.push([c.name, reply ? JSON.parse(reply.meta).outcome.kind : "none", reply?.hasBody ?? false]);
          s.cancel();
          await approval;
        }
        return verdicts;
      }, overrideFrame);
      assert.equal(seenRequests.length, beforeHits, "manifest override checks must send zero Fetch");
      for (const [name, outcome, hasBody] of overrideResults) {
        assert.equal(outcome, "malformed", "override not refused: " + name);
        assert.equal(hasBody, false, "malformed reply must be body-free: " + name);
      }

      // Also verify OpenAI store:true override is rejected before Fetch.
      await grants(page);
      const openaiOverride = await page.evaluate(async bytes => {
        const enc = new TextEncoder();
        const s = await window.velme.beginBuild(Uint8Array.from(bytes), {
          tuple: "openai-responses-gpt-6.3-astra", revision: "31",
        }, () => "31");
        const port = window.activePagePort;
        const realOnMessage = port.onmessage;
        let captured;
        port.onmessage = ev => {
          const parsed = JSON.parse(ev.data.meta);
          if (parsed.tag === "dispatch") { captured = ev.data; return; }
          return realOnMessage(ev);
        };
        const approval = s.approve(window.__grants.shift()).catch(e => e.message);
        await new Promise(resolve => { const p = () => captured ? resolve() : setTimeout(p, 5); p(); });
        port.onmessage = realOnMessage;
        const bodyObj = JSON.parse(new TextDecoder().decode(captured.body));
        bodyObj.store = true;
        window.portTrace = [];
        await realOnMessage({ data: { meta: captured.meta, body: enc.encode(JSON.stringify(bodyObj)) } });
        const reply = window.portTrace.find(e => e.dir === "out" && JSON.parse(e.meta).tag === "reply");
        s.cancel();
        await approval;
        return reply ? JSON.parse(reply.meta).outcome.kind : "none";
      }, overrideFrame);
      assert.equal(openaiOverride, "malformed", "OpenAI store:true override must be refused");
      assert.equal(seenRequests.length, beforeHits, "OpenAI override sent zero Fetch");
    }

    // === SECTION 8: Sentinel key — read, fixture, send exclusion + raw & decoded echo screening + reload clear ===
    {
      // 8a. Read, fixture & send data stay out of prompts!
      const effectSource = [
        "language: velme/0.5",
        "",
        "goal FetchSummary(x: Text) -> Text:",
        "    effects read, send",
        '    plan: "Return the label ok."',
        "    check:",
        '        - result == "ok"',
        "    examples:",
        '        - FetchSummary("a") == "ok"',
        "",
      ].join("\n");
      const effectFrame = await encodeFrameInPage(
        page, allSite.manifest.release_id, "effect_probe.velme", undefined, "FetchSummary",
        buildFrameExpr(
          effectSource,
          'version = 1\nlanguage = "0.5"\n',
          "",
          '{"x":"INPUT-SENTINEL-VALUE"}',
          [],
          [["data/secret.txt", "VFILE-SENTINEL-VALUE"]],
          [{ url: "https://api.example/item", status: 200, headers: [["x-test", "1"]], body: "FIXTURE-SENTINEL-VALUE" }],
        ),
      );
      let sentBody = "";
      routeHandler = async (route, req) => {
        sentBody = req.postData() ?? "";
        return route.fulfill({
          status: 200,
          headers: { ...CORS_HEADERS, "content-type": "application/json" },
          body: codecSuccess("messages", 'return "ok"'),
        });
      };
      const effOut = await runDirectBuild(effectFrame, "anthropic-messages-haiku-5-5", {}, "40");
      assert.equal(effOut.kind, "done");
      assert.equal(effOut.result.status, "ok");
      for (const secret of ["INPUT-SENTINEL-VALUE", "VFILE-SENTINEL-VALUE", "FIXTURE-SENTINEL-VALUE", SENTINEL]) {
        assert(!sentBody.includes(secret), "prompt leaked " + secret);
      }

      // 8b. Raw echo & decoded echo cases (JSON unicode escape + percent encoding).
      const escapedKey = "\\u0073" + SENTINEL.slice(1);
      const percentKey = "%73" + SENTINEL.slice(1);
      for (const [kind, bodyText] of [
        ["raw", JSON.stringify({ stop_reason: "tool_use", content: [{ type: "tool_use", name: "write_goal", input: { body: `return "${SENTINEL}"` } }] })],
        ["decoded-json", `{"stop_reason":"tool_use","content":[{"type":"tool_use","name":"write_goal","input":{"body":"return \\"${escapedKey}\\""}}]}`],
        ["decoded-percent", JSON.stringify({ stop_reason: "tool_use", content: [{ type: "tool_use", name: "write_goal", input: { body: `return "${percentKey}"` } }] })],
      ]) {
        const echoFrame = await encodeFrameInPage(
          page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
          buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Echo test " + kind), galleryLock, "", '{"x":4}', galleryArtifacts),
        );
        routeHandler = async route => route.fulfill({
          status: 200,
          headers: { ...CORS_HEADERS, "content-type": "application/json" },
          body: bodyText,
        });
        const echoOut = await runDirectBuild(echoFrame, "anthropic-messages-haiku-5-5", {}, "41");
        assert.equal(echoOut.kind, "error", kind);
        assert.equal(echoOut.message, "malformed_protocol", kind);
        const reply = echoOut.trace.find(e => e.dir === "out" && JSON.parse(e.meta).tag === "reply");
        assert(reply, kind + ": missing reply");
        assert.equal(JSON.parse(reply.meta).outcome.kind, "credential_echo", kind);
        assert.equal(reply.hasBody, false, kind + ": credential_echo must be body-free");
      }

      await auditNoSentinel(page, "after echo screening");

      // === SECTION 9: P7p2a review finding regressions (f1, f2, f3) ===
      {
        // p7p2a_f1: build_error from start_build and cancel during refused "Preparing build..." must
        // not arm a sticky orphanCancel that poisons subsequent Builds on the same Worker.
        const badPathFrame = await encodeFrameInPage(
          page, allSite.manifest.release_id, "bad_path.txt", undefined, "Main",
          buildFrameExpr(editedSource, galleryLock, "", '{"x":4}', galleryArtifacts),
        );
        const refusedSourceFrame = await encodeFrameInPage(
          page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
          buildFrameExpr("language: velme/0.3\ngoal Broken( -> ???\n", galleryLock, "", '{"x":4}', galleryArtifacts),
        );
        const recoveryFrame = await encodeFrameInPage(
          page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
          buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Recover after build_error."), galleryLock, "", '{"x":4}', galleryArtifacts),
        );
        const recoveryFrame2 = await encodeFrameInPage(
          page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
          buildFrameExpr(gallerySource.replace("Multiply x by 2.", "Recover after cancelled refused build."), galleryLock, "", '{"x":4}', galleryArtifacts),
        );
        routeHandler = async route => route.fulfill({
          status: 200,
          headers: { ...CORS_HEADERS, "content-type": "application/json" },
          body: codecSuccess("messages"),
        });
        await grants(page, 2);
        const f1 = await page.evaluate(async ({ badPathFrame, refusedSourceFrame, recoveryFrame, recoveryFrame2 }) => {
          const workerBefore = window.workersByRole.build;
          const err1 = await window.velme.beginBuild(
            Uint8Array.from(badPathFrame),
            { tuple: "anthropic-messages-haiku-5-5", revision: "50" },
            () => "50",
          ).then(() => "ok", e => e.message);
          const sameWorkerAfterErr = window.workersByRole.build === workerBefore;
          const s1 = await window.velme.beginBuild(
            Uint8Array.from(recoveryFrame),
            { tuple: "anthropic-messages-haiku-5-5", revision: "51" },
            () => "51",
          );
          const res1 = await s1.approve(window.__grants.shift());

          // Cancel while "Preparing build..." on a project that Rust refuses (build_done, no disclose).
          const cancelledP = window.velme.beginBuild(
            Uint8Array.from(refusedSourceFrame),
            { tuple: "anthropic-messages-haiku-5-5", revision: "52" },
            () => "52",
          );
          window.velme.cancel();
          const err2 = await cancelledP.then(v => "refused" in v ? "refused" : "disclosed", e => e.message);
          const s2 = await window.velme.beginBuild(
            Uint8Array.from(recoveryFrame2),
            { tuple: "anthropic-messages-haiku-5-5", revision: "53" },
            () => "53",
          );
          const res2 = await s2.approve(window.__grants.shift());
          return {
            err1,
            sameWorkerAfterErr,
            status1: res1.status,
            err2,
            sameWorkerAfterCancel: window.workersByRole.build === workerBefore,
            status2: res2.status,
          };
        }, { badPathFrame, refusedSourceFrame, recoveryFrame, recoveryFrame2 });
        assert.equal(f1.err1, "malformed_protocol", "p7p2a_f1: Draft::read bad path should emit build_error");
        assert.equal(f1.sameWorkerAfterErr, true, "p7p2a_f1: build_error must not require Worker restart");
        assert.equal(f1.status1, "ok", "p7p2a_f1: Build immediately after build_error must succeed");
        assert(["cancelled", "refused"].includes(f1.err2), "p7p2a_f1: cancelled refused build settles cleanly");
        assert.equal(f1.sameWorkerAfterCancel, true, "p7p2a_f1: cancelled refused build keeps same Worker");
        assert.equal(f1.status2, "ok", "p7p2a_f1: Build after cancelled refused build must succeed");

        // p7p2a_f2: two-file lock preserves sibling file's lock entry AND sibling file's artifact on publish.
        const [siblingId, siblingArtifactText] = galleryArtifacts[0];
        const twoFileLock = [
          'version  = 1',
          'language = "0.3"',
          "",
          "[[goal]]",
          'file          = "other.velme"',
          'name          = "Sibling"',
          'signature     = "b3:1111111111111111111111111111111111111111111111111111111111111111"',
          'contract_key  = "b3:2222222222222222222222222222222222222222222222222222222222222222"',
          `artifact      = "${siblingId}"`,
          "",
          galleryLock.replace(/^#[^\n]*\nversion\s*=\s*1\nlanguage\s*=\s*"[^"]+"\n*/m, ""),
        ].join("\n");
        const twoFileFrame = await encodeFrameInPage(
          page, allSite.manifest.release_id, gallerySourcePath, galleryLockPath, "Main",
          buildFrameExpr(
            gallerySource.replace("Multiply x by 2.", "Two-file lock preservation check."),
            twoFileLock,
            "",
            '{"x":4}',
            galleryArtifacts,
          ),
        );
        const f2Out = await runDirectBuild(twoFileFrame, "anthropic-messages-haiku-5-5", {}, "54");
        assert.equal(f2Out.kind, "done", "p7p2a_f2: two-file build must succeed");
        assert.equal(f2Out.result.status, "ok", "p7p2a_f2: two-file build status ok");
        assert(f2Out.result.lock.includes('file          = "other.velme"'), "p7p2a_f2: sibling file lock entry lost");
        assert(f2Out.result.lock.includes(`artifact      = "${siblingId}"`), "p7p2a_f2: sibling file pin lost");
        assert(
          f2Out.result.artifacts.some(([id, text]) => id === siblingId && text === siblingArtifactText),
          "p7p2a_f2: sibling file artifact lost",
        );

        // p7p2a_f3: ProviderPort.invalidate() resets both undisclosed and active builds (draining terminal)
        // and a failing begin_build leaves ProviderPort idle for subsequent builds.
        // Run directly in Node against the release WASM+glue (page CSP rightly omits wasm-unsafe-eval).
        const glueName = Object.keys(allSite.manifest.sha256).find(k => /velme_web-[0-9a-f]+\.js$/.test(k));
        assert(glueName, "missing glue asset in manifest");
        if (!globalThis.velmeHost) {
          globalThis.velmeHost = Object.freeze({
            admit_inspection: () => {},
            utc: () => Date.now(),
            monotonic: () => performance.now(),
            entropy: () => 42,
          });
        }
        const mod = await import(pathToFileURL(join(allDir, glueName)).href);
        await mod.default({ module_or_path: readFileSync(join(allDir, allSite.wasm.slice(1))) });
        const release = allSite.manifest.release_id;
        const bindMeta = JSON.stringify({ tag: "bind", protocol: "velme-web/1", release, worker: "77" });
        const port = new mod.ProviderPort(release, bindMeta);
        const settings = JSON.stringify({
          revision: "1", key_generation: "1", tuple: "anthropic-messages-haiku-5-5",
          output_tokens: 4096, reply_bytes: 1048576, request_bytes: 262144,
          attempts: 6, attempt_ms: 20000, build_ms: 90000, max_calls_per_build: 50,
        });
        try {
          // 1. Failing begin_build leaves port idle.
          assert.throws(
            () => port.begin_build(release, settings, Uint8Array.from(badPathFrame)),
            err => String(err) === "malformed_protocol",
            "p7p2a_f3: bad frame rejected",
          );
          assert.equal(port.is_idle(), true, "p7p2a_f3: failing begin_build must leave port idle");
          // 2. Disclose -> invalidate (simulating checkMemory() throwing before channel.postMessage) -> idle -> next build succeeds.
          const r1 = JSON.parse(port.begin_build(release, settings, Uint8Array.from(recoveryFrame)));
          assert.equal(r1.status, "disclosed");
          assert.equal(port.is_idle(), false);
          port.invalidate();
          assert.equal(port.is_idle(), true, "p7p2a_f3: invalidate after disclose restores idle");
          // 3. Disclose -> approve -> invalidate (draining terminal) -> idle -> third build succeeds.
          const r2 = JSON.parse(port.begin_build(release, settings, Uint8Array.from(recoveryFrame)));
          assert.equal(r2.status, "disclosed", "p7p2a_f3: next build after disclose invalidate succeeds");
          const d2 = JSON.parse(r2.disclose);
          port.receive_port(JSON.stringify({
            tag: "approve", build: d2.build, revision: d2.revision,
            key_generation: d2.key_generation, tuple: d2.tuple,
          }), new Uint8Array(0));
          assert.equal(port.is_idle(), false);
          port.invalidate();
          assert.equal(port.is_idle(), true, "p7p2a_f3: invalidate after approve drains terminal & restores idle");
          const r3 = JSON.parse(port.begin_build(release, settings, Uint8Array.from(recoveryFrame)));
          assert.equal(r3.status, "disclosed", "p7p2a_f3: next build after active invalidate succeeds");
          port.invalidate();
        } finally {
          port.free();
        }
      }

      // 8c. Reload clears volatile summaries and key.
      assert((await page.evaluate(() => window.velme.summaries.length)) > 0, "expected volatile summaries before reload");
      await page.reload();
      await page.waitForFunction(() => window.velme?.manifest);
      assert.deepEqual(await page.evaluate(() => window.velme.summaries), [], "summaries must clear on reload");
      assert.equal(await page.evaluate(() => window.velme.hasKey), false, "key must clear on reload");
      await auditNoSentinel(page, "after reload");
    }

    await page.close();
  }

  assert.deepEqual(unexpectedNetwork, [], "unexpected external network call");
  assert.deepEqual(errors, [], "browser console or page errors");
} catch (error) {
  for (const p of browser.contexts().flatMap(c => c.pages())) {
    try {
      const snap = await p.evaluate(() => ({
        footer: document.querySelector("footer")?.innerText,
        dialog: document.querySelector("dialog[open]")?.innerText?.slice(0, 2000),
        portTrace: window.portTrace?.slice(-8),
        workerMsgs: window.workerMsgs?.slice(-8),
        violations: window.violations,
      }));
      console.error("PAGE STATE:", JSON.stringify(snap));
    } catch { /* ignore */ }
  }
  console.error("ERRORS:", errors.slice(0, 5));
  throw error;
} finally {
  await browser.close();
  zeroSite.server.close();
  allSite.server.close();
  subsetSite.server.close();
  mismatchSite.server.close();
  clearTimeout(watchdog);
}
