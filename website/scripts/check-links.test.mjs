import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

function check(t, files) {
  const root = mkdtempSync(join(tmpdir(), "velme-links-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const [path, contents] of Object.entries(files)) {
    mkdirSync(join(root, path, ".."), { recursive: true });
    writeFileSync(join(root, path), contents);
  }
  return spawnSync(process.execPath,
    [fileURLToPath(new URL("./check-links.mjs", import.meta.url)), root], { encoding: "utf8" });
}

for (const [name, files, error] of [
  ["duplicate capability id on a linked page", {
    "index.html": '<a href="/builtins/#random">Random</a>',
    "builtins/index.html": '<h3 id="random">Random</h3><h3 id="r&#97;ndom">Capability</h3>'
  }, /builtins\/index.html: duplicate id random/],
  ["D-320 site 404 broken recovery link", {
    "index.html": '<a href="/">Home</a>',
    "404.html": '<a href="/missing/">Guide</a>'
  }, /404\.html: missing file for \/missing\//],
  ["empty build", {}, /No HTML/],
  ["non-HTML output", { "only.js": "" }, /No HTML/],
  ["page without links", { "index.html": "<p>Empty</p>" }, /No HTML/],
  ["missing file", { "index.html": "<img src='../missing.png'>" }, /missing file for ..\/missing.png/],
  ["missing fragment", { "index.html": '<a href="/guide/#start">Guide</a>', "guide/index.html": "" }, /missing fragment/],
  ["script src after quoted greater-than", {
    "index.html": '<script data-title="a > b" src="/missing.js"></script><a href="/">Home</a>'
  }, /missing file for \/missing.js/]
]) {
  test("rejects " + name, t => {
    const result = check(t, files);
    assert.equal(result.status, 1);
    assert.match(result.stderr, error);
  });
}

test("decodes references in IDs and URLs and ignores raw text and comments", t => {
  const result = check(t, {
    "index.html": `<a href="/guide/#caf&#233;">Guide</a><a href="https://example.org/">External</a>
      <script>let html = '<a href="/missing">';</script><style>/* <img src="/missing"> */</style>
      <textarea><a href="/missing"></textarea><!-- <img src="/missing"> -->`,
    "guide/index.html": `<h1 id="café">Start</h1><a href="#caf&#xE9;">Top</a>
      <p id='a&amp;b&quot;&apos;&lt;&gt;'></p><a href="#a&#38;b%22%27%3C%3E">More</a>`
  });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /example.org/);
});
