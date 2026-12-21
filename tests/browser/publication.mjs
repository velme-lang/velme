// R-REL-20. Recheck the public subtree after all verification steps and just before artifact upload.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, readdir } from "node:fs/promises";
import { join, relative } from "node:path";
import { pathToFileURL } from "node:url";

// These five root hashes describe the release inputs. Their public copies have release-specific paths.
const inputs = new Set(["velme_web_bg.wasm", "velme_web.js", "worker.mjs", "state-worker.mjs", "state-table.json", "shell-worker.mjs", "shell-table.json"]);

export async function checkPublication(dir) {
  const { sha256 } = JSON.parse(await readFile(join(dir, "manifest.json")));
  const expected = new Set(Object.keys(sha256).filter(name => !inputs.has(name)));
  for (const file of ["index.html", "manifest.json", "404.html", "_headers"]) {
    assert(expected.has(file), "publication record lacks " + file);
  }
  const root = join(dir, "site");
  for (const entry of await readdir(root, {recursive: true, withFileTypes: true})) {
    if (entry.isDirectory()) continue;
    const path = join(entry.parentPath, entry.name);
    const name = relative(root, path).replaceAll("\\", "/");
    assert(entry.isFile() && expected.delete(name), "unexpected public file " + name);
    const digest = createHash("sha256").update(await readFile(path)).digest("hex");
    assert.equal(digest, sha256[name], "changed public file " + name);
  }
  assert.equal(expected.size, 0, "missing public files " + [...expected].join(", "));
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const timer = setTimeout(() => { console.error("publication check deadline"); process.exit(124); }, 30000);
  try {
    await checkPublication("target/browser-release");
    console.log("Verified public file set and digests");
  } finally {
    clearTimeout(timer);
  }
}
