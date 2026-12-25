import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { inflate, readProject } from "../../playground/project.ts";
import { playground } from "../src/lib/playground.js";
import { addLinks, pendingExamples, pendingMessage, programs, release, pinnedRelease, resolveRelease } from "./playground.mjs";
import released from "../released.json" with { type: "json" };

const guide = readdirSync("src/routes/guide");
const topics = ["describe", "goals", "checks", "input-domains", "effects", "secrets", "send", "locks"];
const pages = ["quickstart", ...guide.map(topic => "guide/" + topic)];

test("the guide covers every topic", () => {
  assert.deepEqual(guide.sort(), topics.sort());
});

// Build once, including on a clean checkout and with a custom cargo target directory.
function cli() {
  const messages = execFileSync("cargo", ["build", "--offline", "-q", "-p", "velme-cli", "--message-format=json"], {
    cwd: "..", encoding: "utf8", timeout: 180000, maxBuffer: 16 * 1024 * 1024
  });
  return messages.trim().split("\n").map(line => JSON.parse(line)).find(m => m.target?.name === "velme" && m.executable).executable;
}

const velme = cli();
function run(...args) {
  return execFileSync(velme, args, { cwd: "..", encoding: "utf8", timeout: 15000, stdio: "pipe", env: {
    PATH: process.env.PATH, NO_COLOR: "1"
  }}).trimEnd();
}

function checkArgs(command, name, file) {
  assert.equal(command, "check " + name, "invalid check command: " + command);
  return ["check", file];
}

for (const page of pages) {
  test(`${page} checks offline, quotes real output and shares the exact source`, async t => {
    const dir = mkdtempSync(join(tmpdir(), "velme-guide-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const path = `/src/routes/${page}/+page.md`;
    const md = readFileSync("." + path, "utf8");
    const snippets = programs(md);
    assert(snippets.length > 0);
    const outputs = [...md.matchAll(/^```sh\nvelme (.+)\n```\n\n```text\n([\s\S]*?)\n```/gm)];
    assert.equal(outputs.length, [...md.matchAll(/^```text$/gm)].length, "unpaired CLI output");
    const { code } = await addLinks(md, path);
    const links = [...code.matchAll(/\[Open in playground\]\(([^)]+)\)/g)];
    assert.equal(links.length, snippets.length);
    for (const [i, { source }] of snippets.entries()) {
      const file = join(dir, `program${i}.velme`);
      writeFileSync(file, source);
      const name = md.match(/(?:Save this(?: program)? as|Replace the contents of) `([\w./-]+\.velme)`/)?.[1];
      const checks = [...md.matchAll(/^velme (check .+)$/gm)];
      if (page !== "guide/locks") assert(checks.length && name, "missing displayed check or source filename");
      const output = new Map();
      if (!checks.length) run("check", file);
      for (const [, command] of checks) output.set(command, run(...checkArgs(command, name, file)));
      const url = new URL(links[i][1]);
      assert.equal(url.origin, playground);
      assert.equal(url.pathname + url.search, "/");
      assert(url.hash.startsWith("#project="));
      const shared = readProject(await inflate(url.hash.slice(9)));
      assert.equal(shared.source, source);
      assert.equal(shared.id, "untitled.velme");
      assert.equal(shared.release, release);
      assert.equal(shared.lock, `version = 1\nlanguage = "${source.split("/")[1].split("\n")[0]}"\n`);
      if (page === "guide/locks") {
        assert.equal(source, readFileSync("../examples/beginner/add.velme", "utf8"));
        run("build", "examples/beginner/add.velme", "--locked", "--offline");
      }
      if (page === "guide/input-domains") {
        writeFileSync(file, source.replace('Quote("air", 1)', 'Quote("air", 0)'));
        assert.throws(() => run("check", file), /VL0204/);
      }
      for (const [, command, expected] of outputs) {
        assert.match(command, /^(check |(?:run|test) examples\/beginner\/add\.velme)/);
        const actual = command.startsWith("check ") ? output.get(command) : run(...command.split(" "));
        assert.equal(expected, actual);
      }
    }
  });
}

test("unsupported Markdown fences cannot bypass guide checks or sharing", async () => {
  for (const fence of ["~~~velme", "````velme", "  ```velme", "``` velme", "```velme title"]) {
    await assert.rejects(addLinks(fence + "\ninvalid\n" + fence.slice(0, 3), "/src/routes/guide/goals/+page.md"), /unsupported fence/);
  }
});

// The published playground has no describe step until the release after v0.5.0-alpha.1.
test("pages that describe drafting say it comes with the next release exactly until it ships", () => {
  const before = released.tag === "v0.5.0-alpha.1";
  const page = readFileSync("src/routes/guide/describe/+page.md", "utf8");
  assert.equal(page.split("\n").includes("Describing a program and sharing it as an app come with the next playground release."), before);
  for (const path of ["src/routes/+page.md", "../README.md"]) {
    assert.equal(readFileSync(path, "utf8").includes("from its next release"), before, path);
  }
});

test("Windows secret instructions require the environment variable", () => {
  const page = readFileSync("src/routes/guide/secrets/+page.md", "utf8");
  assert.match(page, /On Windows, .*VELME_SECRET_STATUS.*required/);
  assert.match(page, /On Unix, .*secrets\.toml/);
});

test("a typo in the displayed check command cannot pass on another invocation's output", () => {
  assert.throws(() => checkArgs("check labels.velme --typo", "labels.velme", "temp.velme"), /invalid check command/);
  assert.throws(() => checkArgs("check typo.velme", "labels.velme", "temp.velme"), /invalid check command/);
});

test("playground links accept only a lowercase SHA-256 release override", () => {
  const id = "af".repeat(32);
  assert.equal(resolveRelease(id), id);
  assert.equal(release, process.env.VELME_PLAYGROUND_RELEASE ?? pinnedRelease);
  for (const bad of ["", id.toUpperCase(), id.slice(1), id + "0", "g".repeat(64)]) {
    assert.throws(() => resolveRelease(bad), /VELME_PLAYGROUND_RELEASE/);
  }
});

const wasm = "../target/browser-release/velme_web_bg.wasm";
// The WASM bytes differ by build host; the pin is the Linux x86_64 build that release.yml publishes.
const releaseHost = process.platform === "linux" && process.arch === "x64";
// D-354: between releases main keeps the released pin while its WASM moves on, so only a release tag run
// (release.yml sets VELME_RELEASE_TAG) must build the pinned bytes.
const releaseRun = Boolean(process.env.VELME_RELEASE_TAG);
test("the site pin matches the WASM published by browser gates", {
  skip: (!releaseRun && "D-354: checked only on a release tag run")
    || (!existsSync(wasm) && "no staged browser release in this checkout")
    || (!releaseHost && "the pin is the Linux x86_64 build")
}, () => {
  assert.equal(pinnedRelease, createHash("sha256").update(readFileSync(wasm)).digest("hex"));
});

test("ac_rel_10 gate-p8 arch 2: only pages requiring an unreleased version show the source install note", async () => {
  const examples = readdirSync("src/routes/examples").map(name => "examples/" + name);
  const compare = new Intl.Collator("en", { numeric: true }).compare;
  for (const page of [...pages, ...examples]) {
    const path = `/src/routes/${page}/+page.md`;
    const md = readFileSync("." + path, "utf8");
    const versions = [...md.matchAll(/^```velme\r?\nlanguage: (velme\/\d+\.\d+)$/gm)].map(m => m[1]);
    assert(versions.length, page);
    // gate-p8 review 1: these features first ship in 0.5, independent of snippet headers.
    if (["guide/secrets", "guide/send"].includes(page)) {
      assert.match(md, /^---\nrequires: "0\.5"\n---/);
      versions.push("velme/0.5");
    }
    const newest = versions.sort(compare).at(-1);
    const { code } = await addLinks(md, path);
    const notes = code.replace(/<!--[\s\S]*?-->/g, "").match(/^.*not released yet.*$/gm) ?? [];
    const expected = `Needs Velme ${newest.slice(6)}, not released yet. [Install from source](/install/#build-from-source) meanwhile.`;
    assert.deepEqual(notes, compare(newest, released.language) > 0 ? [expected] : [], page);
  }
});

test("ac_rel_10 gate-p8 review 1: released feature requirements need no note", async () => {
  for (const version of ["0.3", released.language.slice(6)]) {
    const md = `---\nrequires: "${version}"\n---\n\n# Released\n`;
    const { code } = await addLinks(md, "/src/routes/guide/secrets/+page.md");
    assert.equal(code, md);
  }
});

test("professional pages reproduce the locked gallery programs and CLI output", async () => {
  const cards = JSON.parse(readFileSync("../tests/browser/gallery.json", "utf8"))
    .filter(card => card.source.startsWith("examples/professional/"));
  assert.equal(cards.length, 3);
  assert.deepEqual(readdirSync("src/routes/examples").sort(), cards.map(card =>
    card.source.split("/").at(-1).replace(/\.velme$/, "")).sort());
  for (const { source, goal, input } of cards) {
    const page = source.replace("professional/", "").replace(/\.velme$/, "");
    const md = readFileSync(`src/routes/${page}/+page.md`, "utf8");
    assert.deepEqual(programs(md).map(p => p.source), [readFileSync("../" + source, "utf8")]);
    const { code } = await addLinks(md, `/src/routes/${page}/+page.md`);
    const visible = code.replace(/<!--[\s\S]*?-->/g, "");
    const pending = pendingExamples.includes(source);
    const links = visible.match(/\[Open in playground\]\([^)]+\)/g) ?? [];
    assert.deepEqual(links, pending ? [] : [`[Open in playground](${playground}/#gallery=${encodeURIComponent(source)})`]);
    assert.equal(visible.split("\n").filter(line => line === pendingMessage).length, pending ? 1 : 0);
    const args = Object.entries(input).flatMap(([key, value]) => ["--arg", key + "=" + JSON.stringify(value)]);
    const commands = [["check", source], ["run", source, "--goal", goal, "--locked", ...args]];
    const outputs = [...md.matchAll(/^```sh\nvelme (.+)\n```\n\n```text\n([\s\S]*?)\n```/gm)];
    assert.equal(outputs.length, commands.length);
    for (const [i, command] of commands.entries()) {
      assert.equal(outputs[i][1], command.map(arg => arg.includes('"') ? `'${arg}'` : arg).join(" "));
      assert.equal(outputs[i][2], run(...command));
    }
  }
});

test("ac_rel_09 playground source lists every pinned demo with its tests and lock", () => {
  const md = readFileSync("src/routes/playground-source/+page.md", "utf8");
  const { dir, demos } = JSON.parse(readFileSync("../tests/browser/state.json", "utf8"));
  assert.ok(demos.length);
  assert.ok(md.includes("](https://play.velme.dev/)"));
  const base = "https://github.com/velme-lang/velme/blob/" + released.tag + "/";
  const links = [...md.matchAll(/\]\((https:\/\/github\.com\/[^)]+)\)/g)].map(m => m[1]);
  const paths = demos.flatMap(d => [dir + "/" + d.file, dir + "/velme.lock"]);
  // Settings first shipped after v0.5.0-alpha.1 (D-333).
  const shell = JSON.parse(readFileSync("../tests/browser/shell.json", "utf8"));
  assert.ok(shell.demos.some(d => d.id === "settings"));
  const settings = shell.demos.flatMap(d => [shell.dir + "/" + d.file, shell.dir + "/velme.lock"]);
  const shellBase = released.tag === "v0.5.0-alpha.1" ? "https://github.com/velme-lang/velme/blob/main/" : base;
  assert.deepEqual(links, [...paths.map(path => base + path), ...settings.map(path => shellBase + path)]);
  for (const path of [...paths, ...settings]) assert.ok(existsSync("../" + path), path);
  assert.doesNotMatch(md, /^```velme/m);
});
