import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const root = process.argv[2] ?? "build";
const files = new Set();
const pages = new Map();
const external = new Set();
const errors = [];
const origin = "https://velme.dev";

const named = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: "\u00a0", eacute: "é" };

function decode(value) {
  return value.replace(/&(#[0-9]+|#[xX][0-9a-fA-F]+|[a-zA-Z]+);/g, (ref, name) => {
    if (!name.startsWith("#")) return Object.hasOwn(named, name) ? named[name] : ref;
    const code = Number(name.slice(1).replace(/^x/i, "0x"));
    return code > 0 && code <= 0x10ffff && !(code >= 0xd800 && code <= 0xdfff)
      ? String.fromCodePoint(code) : "\ufffd";
  });
}

// Kit emits complete tags. Scan the opening tag before skipping raw text so script src survives.
function scan(html, path) {
  const ids = new Set();
  const links = [];
  const tags = /<!--[\s\S]*?-->|<([a-z][\w:-]*)(?:[^>"']|"[^"]*"|'[^']*')*>/gi;
  for (let match; (match = tags.exec(html));) {
    const [tag, name] = match;
    if (!name) continue;
    const attrs = /\s+([^\s=/>]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/g;
    for (const [, key, double, single, bare] of tag.matchAll(attrs)) {
      const value = decode(double ?? single ?? bare);
      if (key.toLowerCase() === "id") {
        if (ids.has(value)) errors.push(`${path}: duplicate id ${value}`);
        ids.add(value);
      }
      if (/^(href|src)$/i.test(key)) links.push(value);
    }
    if (/^(script|style|textarea|title)$/i.test(name)) {
      const close = new RegExp(`</${name}\\s*>`, "gi");
      close.lastIndex = tags.lastIndex;
      if (!close.exec(html)) break;
      tags.lastIndex = close.lastIndex;
    }
  }
  return { ids, links };
}

function walk(dir) {
  for (const entry of readdirSync(join(root, dir), { withFileTypes: true })) {
    const path = dir + "/" + entry.name;
    if (entry.isDirectory()) walk(path);
    else {
      files.add(path);
      if (path.endsWith(".html")) {
        const { ids, links } = scan(readFileSync(join(root, path), "utf8"), path);
        pages.set(path, { ids, links });
      }
    }
  }
}

walk("");
let count = 0;
for (const [page, { links }] of pages) {
  for (const link of links) {
    try {
      const url = new URL(link, origin + page);
      if (url.origin !== origin) {
        if (url.protocol !== "data:") external.add(url.href);
        continue;
      }
      count++;
      let path = decodeURIComponent(url.pathname);
      if (!files.has(path)) path = path.replace(/\/?$/, "/index.html");
      if (!files.has(path)) errors.push(`${page}: missing file for ${link}`);
      else if (url.hash && !pages.get(path)?.ids.has(decodeURIComponent(url.hash.slice(1)))) {
        errors.push(`${page}: missing fragment for ${link}`);
      }
    } catch {
      errors.push(`${page}: invalid URL ${link}`);
    }
  }
}
if (!pages.size || !count) errors.push("No HTML pages with internal links");
for (const link of [...external].sort()) console.log("External (unchecked)", link);
if (errors.length) {
  console.error(errors.join("\n"));
  process.exitCode = 1;
} else console.log("Internal links and fragments passed");
