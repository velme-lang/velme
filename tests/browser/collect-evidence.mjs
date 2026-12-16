// Live release-evidence collector (R-SEC-22, D-303).
// Invoked only by the operator via `cargo xtask collect-provider-evidence`; never called by tests.
// Reads the API key solely from VELME_PROVIDER_KEY and never logs, persists or passes it to Chromium's env.
import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "playwright-core";
import { grants, serve } from "./pages.mjs";

export function browserLaunchEnv(env = process.env) {
  const clean = {};
  for (const [k, v] of Object.entries(env)) {
    if (v === undefined) continue;
    const upper = k.toUpperCase();
    if (upper === "VELME_PROVIDER_KEY" || upper.endsWith("_API_KEY") || upper.startsWith("VELME_SECRET_")) {
      continue;
    }
    clean[k] = v;
  }
  return clean;
}

export function assertNoRoutesInstalled(page) {
  const ctx = page.context();
  assert(
    Array.isArray(page._routes) && page._routes.length === 0,
    "collect-evidence must run with no Playwright page routes installed",
  );
  assert(
    Array.isArray(ctx._routes) && ctx._routes.length === 0,
    "collect-evidence must run with no Playwright context routes installed",
  );
}

// A readable response to a cross-origin POST carrying non-safelisted headers implies Chromium's CORS
// preflight succeeded without Playwright route interception (C3).
export function derivePreflight({ resultOk, pageOrigin, targetOrigin, postCount, postStatus, postAllowOrigin }) {
  assert(pageOrigin && targetOrigin && pageOrigin !== targetOrigin, "probe must be cross-origin");
  assert.equal(resultOk, true, "live capped generation failed");
  assert(postCount >= 1, "no cross-origin provider POST observed");
  assert(postStatus >= 200 && postStatus < 300, "cross-origin provider POST did not succeed (status " + postStatus + ")");
  checkAllowOrigin(pageOrigin, postAllowOrigin);
  return {
    ok: true,
    status: postStatus,
    origin: targetOrigin,
    access_control_allow_origin: postAllowOrigin,
  };
}

function checkAllowOrigin(pageOrigin, postAllowOrigin) {
  assert(
    postAllowOrigin === "*" || postAllowOrigin === pageOrigin,
    "missing or non-matching access-control-allow-origin header (" + JSON.stringify(postAllowOrigin) + ")",
  );
}

// Check the public origin without a credential, a generation request or a billable POST.
export async function keylessPreflight(origin, targets, request = fetch) {
  assert(targets.length, "no preflight targets");
  const seen = new Set();
  for (const { url, headers } of targets) {
    const key = [url, ...headers].join(",");
    if (seen.has(key)) continue;
    seen.add(key);
    assert(headers.length && new URL(url).protocol === "https:");
    const response = await request(url, {
      method: "OPTIONS", redirect: "error", signal: AbortSignal.timeout(10000),
      headers: { Origin: origin, "Access-Control-Request-Method": "POST",
        "Access-Control-Request-Headers": headers.join(",") }
    });
    assert(response.ok, "preflight failed for " + url);
    checkAllowOrigin(origin, response.headers.get("access-control-allow-origin"));
    const values = name => (response.headers.get(name) ?? "").toLowerCase().split(/\s*,\s*/);
    // POST is CORS-safelisted. The requested headers are what require preflight.
    const allowed = values("access-control-allow-headers");
    for (const name of headers) {
      assert(allowed.includes(name) || (name !== "authorization" && allowed.includes("*")), "preflight denied " + name);
    }
  }
}

async function main() {
  const watchdog = setTimeout(() => { console.error("collect-evidence deadline"); process.exit(1); }, 110_000);
  const [siteDir, tupleId, outPath] = process.argv.slice(2);
  const apiKey = process.env.VELME_PROVIDER_KEY ?? "";
  if (!siteDir || !tupleId || !outPath || !apiKey) {
    console.error("usage: node tests/browser/collect-evidence.mjs <private-site-dir> <tuple-id> <out.json> (with VELME_PROVIDER_KEY)");
    process.exit(2);
  }

  const CAP = 256;
  const site = await serve(siteDir);
  const browser = await chromium.launch({ headless: true, env: browserLaunchEnv() });

  try {
    const tuple = site.manifest.providers?.tuples?.find(t => t.id === tupleId);
    assert(tuple, "private generation missing candidate tuple " + tupleId);
    const targetOrigin = new URL(tuple.url).origin;

    const page = await browser.newPage();
    assertNoRoutesInstalled(page);
    const cspViolations = [];
    const consoleErrors = [];
    let postCount = 0;
    let postStatus = 0;
    let postAllowOrigin = "";

    page.on("console", m => { if (m.type() === "error") consoleErrors.push(m.text()); });
    page.on("response", res => {
      if (res.url() === tuple.url && res.request().method() === "POST") {
        postCount++;
        postStatus = res.status();
        postAllowOrigin = res.headers()["access-control-allow-origin"] ?? "";
      }
    });
    await page.addInitScript(() => {
      window.cspViolations = [];
      addEventListener("securitypolicyviolation", e => window.cspViolations.push(e.effectiveDirective));
    });

    await page.goto(site.origin);
    await page.waitForFunction(() => window.velme?.manifest);

    // Build a minimal single-goal project in memory with a strict 256-token output cap.
    const source = [
      "language: velme/0.3",
      "",
      "goal Inc(n: Number) -> Number:",
      '    plan: "Return n + 1."',
      "    check:",
      "        - result == n + 1",
      "    examples:",
      "        - Inc(2) == 3",
      "",
    ].join("\n");
    const lock = 'version = 1\nlanguage = "0.3"\n';
    await grants(page);
    const result = await page.evaluate(async ({ source, lock, tupleId, release, key, cap }) => {
      const enc = new TextEncoder();
      const header = {
        protocol: "velme-web/1", build: release, path: "probe.velme", goal: "Inc",
        artifacts: [], files: 0, trace: false, preview: false,
        fetch: [], send: [], read: [], write: [], fixtures: [],
      };
      const parts = [JSON.stringify(header), source, lock, "", '{"n":2}'].map(s => enc.encode(s));
      const total = parts.reduce((n, p) => n + 4 + p.length, 0);
      const buf = new Uint8Array(total);
      const view = new DataView(buf.buffer);
      let off = 0;
      for (const p of parts) { view.setUint32(off, p.length, true); buf.set(p, off + 4); off += 4 + p.length; }

      window.velme.setKey(key);
      try {
        const session = await window.velme.beginBuild(buf, {
          tuple: tupleId,
          revision: "1",
          limits: { output_tokens: cap, build_ms: 60_000, attempt_ms: 20_000, attempts: 3 },
        }, () => "1");
        if ("refused" in session) return { ok: false, reason: "refused" };
        const built = await session.approve(window.__grants.shift());
        return { ok: built.status === "ok" && typeof built.lock === "string", lock: built.lock ?? "" };
      } finally {
        window.velme.forgetKey();
      }
    }, { source, lock, tupleId, release: site.manifest.release_id, key: apiKey, cap: CAP });

    assertNoRoutesInstalled(page);
    cspViolations.push(...await page.evaluate(() => window.cspViolations));
    assert.deepEqual(cspViolations, [], "CSP violations during live evidence probe");
    const preflight = derivePreflight({
      resultOk: result.ok,
      pageOrigin: site.origin,
      targetOrigin,
      postCount,
      postStatus,
      postAllowOrigin,
    });
    assert.deepEqual(consoleErrors, [], "console errors during live probe");

    const artifact = /artifact\s*=\s*"(b3:[0-9a-f]{64})"/.exec(result.lock)?.[1] ?? "";
    assert(artifact.startsWith("b3:"), "missing verified artifact digest");

    const controllerName = site.manifest.controller;
    const entry = {
      tuple: tupleId,
      fixture: false,
      page_origin: site.origin,
      assets: {
        release_id: site.manifest.release_id,
        glue: site.manifest.sha256["velme_web.js"],
        worker: site.manifest.sha256["worker.mjs"],
        controller: site.manifest.sha256[controllerName],
      },
      chromium: browser.version(),
      recorded_at: new Date().toISOString(),
      preflight,
      generation: { ok: true, output_tokens_cap: CAP, goal: "Inc", artifact },
    };

    let doc = { schema: "velme-provider-evidence/1", entries: [] };
    try {
      const existing = JSON.parse(await readFile(outPath, "utf8"));
      if (existing?.schema === "velme-provider-evidence/1" && Array.isArray(existing.entries)) doc = existing;
    } catch { /* fresh evidence file */ }
    doc.entries = doc.entries.filter(e => e.tuple !== tupleId);
    doc.entries.push(entry);
    await writeFile(outPath, JSON.stringify(doc, null, 2) + "\n");
    console.log(`Recorded release-bound evidence for ${tupleId} (${entry.assets.release_id.slice(0, 12)}) -> ${outPath}`);
  } finally {
    await browser.close();
    site.server.close();
    clearTimeout(watchdog);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await main();
}
