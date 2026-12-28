import assert from "node:assert/strict";
import { isDeepStrictEqual } from "node:util";

export function observeRequests(server) {
  const requests = [];
  server.on("request", req => {
    requests.push({ url: req.url, method: req.method, headers: req.headers });
  });
  return requests;
}

export function safeRequest({ method, headers }, answers) {
  const text = JSON.stringify(headers);
  return method === "GET" && headers["transfer-encoding"] === undefined &&
    (headers["content-length"] ?? "0") === "0" &&
    answers.every(answer => !text.includes(answer));
}

export async function instrument(browser, origin, { timeout = 5000, overrides = {}, ...options } = {}) {
  const page = await browser.newPage(options);
  page.setDefaultTimeout(timeout);
  const errors = [], outside = [];
  page.on("pageerror", e => errors.push(e.message));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  page.context().on("request", r => { if (new URL(r.url()).origin !== origin) outside.push(r.url()); });
  for (const [path, body] of Object.entries(overrides)) {
    await page.route(origin + "/" + path, async route => {
      if (body === null) return route.fulfill({ status: 404 });
      const response = await route.fetch({ timeout: 5000 });
      await route.fulfill({ response, body });
    });
  }
  await page.addInitScript(() => {
    window.writes = [];
    for (const [target, method] of [
      [Storage.prototype, "setItem"], [IDBFactory.prototype, "open"], [CacheStorage.prototype, "open"],
    ]) {
      const original = target[method];
      target[method] = function (...args) {
        window.writes.push(target.constructor.name + "." + method);
        return original.apply(this, args);
      };
    }
    const cookie = Object.getOwnPropertyDescriptor(Document.prototype, "cookie");
    Object.defineProperty(Document.prototype, "cookie", {
      ...cookie,
      set(value) {
        window.writes.push("document.cookie");
        cookie.set.call(this, value);
      },
    });
    window.violations = [];
    document.addEventListener("securitypolicyviolation", e => window.violations.push(e.blockedURI));
  });
  async function clean(check = (rule, pass) => assert.ok(pass, rule)) {
    const { writes, violations, stored } = await page.evaluate(async () => ({
      writes: window.writes, violations: window.violations,
      stored: [localStorage.length, sessionStorage.length, document.cookie, await indexedDB.databases(), await caches.keys()],
    }));
    check("storage", !writes.length && isDeepStrictEqual(stored, [0, 0, "", [], []]));
    check("network", !outside.length);
    assert.deepEqual(errors, []);
    assert.deepEqual(violations, []);
  }
  return { page, clean, errors };
}
