import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const scripts = "script-src 'self' 'wasm-unsafe-eval'";
const policy = `default-src 'none'; ${scripts}; style-src 'self'; img-src 'self'; font-src 'self'; worker-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'`;

export function siteHeaders(hashes, immutable = false) {
  return {
    "content-security-policy": policy.replace(scripts, [scripts, ...hashes].join(" ")),
    "cache-control": immutable ? "public, max-age=31536000, immutable" : "no-cache",
    "x-content-type-options": "nosniff",
    "referrer-policy": "no-referrer"
  };
}

// Kit emits a per-page meta policy. Pages also needs an HTTP policy for frame-ancestors.
export function bootstrapHashes(html) {
  const meta = html.match(/<meta http-equiv="content-security-policy" content="([^"]+)">/i)?.[1];
  assert(meta?.startsWith(scripts + " "), "missing Kit hash policy");
  const hashes = [];
  const allowed = new Set(meta.split(";")[0].split(/\s+/));
  // Consume whole attribute values, including quoted '>' and text resembling another attribute.
  const elements = /<(script|style)(?=[\s/>])((?:[^>"']|"[^"]*"|'[^']*')*)>([\s\S]*?)<\/\1\s*>/gi;
  for (const [, tag, attrs, body] of html.matchAll(elements)) {
    // The HTTP style-src allows no hashes, even if a script with identical bytes is listed.
    assert(tag.toLowerCase() !== "style", "inline style blocked by Pages CSP");
    const attributes = attrs.matchAll(/([^\s=/>]+)(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+))?/g);
    if (Array.from(attributes).some(([, name]) => name.toLowerCase() === "src")) continue;
    const hash = "'sha256-" + createHash("sha256").update(body).digest("base64") + "'";
    assert(allowed.has(hash), "inline script blocked by Kit CSP");
    hashes.push(hash);
  }
  assert(hashes.length, "no bootstrap checked");
  assert(!/<[^>]+\s(?:style|on\w+)=/i.test(html), "inline style or handler");
  return hashes;
}

export function checkHeaders(text, hashes) {
  const rules = text.trimEnd().split(/\n(?=\/)/);
  assert(rules.length <= 100, "Pages rule count");
  for (const rule of rules) assert(rule.length + 1 <= 2000, "Pages rule length");
  const [base, assets] = rules;
  assert.equal(rules.length, 2);
  const [path, ...fields] = base.split("\n");
  assert.equal(path, "/*");
  const headers = {};
  for (const line of fields) {
    const [, key, value] = /^  ([\w-]+): (.+)$/.exec(line) ?? [];
    assert(key && !headers[key.toLowerCase()], "duplicate or invalid header");
    headers[key.toLowerCase()] = value;
  }
  assert.deepEqual(headers, siteHeaders(hashes));
  assert.equal(assets, "/_app/immutable/*\n  ! Cache-Control\n  Cache-Control: " + siteHeaders(hashes, true)["cache-control"]);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const pages = readdirSync("build", { recursive: true }).filter(name => name.endsWith(".html")).sort();
  assert(pages.includes("index.html"), "no home page");
  const hashes = [...new Set(pages.flatMap(name => bootstrapHashes(readFileSync("build/" + name, "utf8"))))];
  const template = readFileSync("build/_headers", "utf8");
  const text = template.replace(scripts + ";", [scripts, ...hashes].join(" ") + ";");
  writeFileSync("build/_headers", text);
  checkHeaders(readFileSync("build/_headers", "utf8"), hashes);
  console.log("Pages headers and bootstrap hashes passed");
}
