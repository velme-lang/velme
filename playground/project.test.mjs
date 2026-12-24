// The share links (R-WEB-14, R-WEB-18): what they carry, and which damaged ones a reader refuses.
import assert from "node:assert/strict";
import test from "node:test";
import { crc32, deflateRawSync, inflateRawSync } from "node:zlib";
import { appRefusal, cap, fragment, inflate, own, payload, readProject, stored, unzip, zip } from "./project.ts";

const release = "a".repeat(64);
const key = digit => "b3:" + digit.repeat(64);
const pin = (name, artifact) => `\n[[goal]]\nname = "${name}"\nartifact = "${artifact}"\n`;
const project = {
  id: "examples/x/double.velme", goal: "Double", input: '{"x": 9007199254740993, "s": "é\u202e"}',
  source: "language: velme/0.4\n\ngoal Double(x: Number) -> Number:\n    plan: \"Multiply x by 2.\"\r\n",
  lock: 'version = 1\nlanguage = "0.4"\n' + pin("Double", key("c")) + pin("AddOne", key("1")) + pin("Same", key("c")) + pin("Lost", key("d")),
  // Held out of key order, one twice, and one that the lock doesn't name.
  artifacts: [[key("c"), '{"body": "é\\n"}'], [key("1"), "one"], [key("c"), '{"body": "é\\n"}'], [key("e"), "unnamed"]],
};
const { artifacts: _, goal, ...files } = project;
const text = { release, ...files };
const carried = [[key("1"), "one"], [key("c"), '{"body": "é\\n"}']];
const encode = value => new Uint8Array(Buffer.from(JSON.stringify(value)));
const body = hash => hash.slice(hash.indexOf("=") + 1);
const open = async hash => readProject(await inflate(body(hash), hash.startsWith("#app=")), hash.startsWith("#app="));

test("ac_web_18 a link carries its goal and the held artifacts its lock names, once and in key order", async () => {
  const hash = await fragment(payload(project, release));
  assert.match(hash, /^#project=[\w-]+$/);
  assert.deepEqual(await open(hash), { ...text, goal, artifacts: carried });
  assert.deepEqual(Object.keys(JSON.parse(inflateRawSync(Buffer.from(body(hash), "base64url")))),
    ["release", "id", "source", "lock", "input", "goal", "artifacts"]);
  assert.deepEqual((await open(await fragment(payload({ ...project, lock: "" }, release)))).artifacts, []);
});

test("ac_web_18 an app link round-trips its goal, project and artifacts byte for byte", async () => {
  const bytes = payload(project, release);
  const hash = await fragment(bytes, true);
  assert.match(hash, /^#app=[\w-]+$/);
  assert.deepEqual(await open(hash), { ...text, goal, artifacts: carried });
  // Raw deflate, then the CRC-32 of the deflated bytes, least significant byte first.
  const written = Buffer.from(body(hash), "base64url");
  const deflated = written.subarray(0, -4);
  assert.equal(written.readUInt32LE(written.length - 4), crc32(deflated));
  assert.deepEqual(inflateRawSync(deflated), Buffer.from(bytes));
});

test("ac_web_18 an older link has no goal or artifacts and an unknown member is ignored", async () => {
  const old = await open(await fragment(encode(text)));
  assert.deepEqual(old, { ...text, goal: undefined, artifacts: undefined });
  const later = await open(await fragment(encode({ ...text, artifacts: [], goal, more: 1 })));
  assert.deepEqual(later, { ...text, goal, artifacts: [] });
});

test("ac_web_18 a project the gallery lacks is its own original, with its lock beside its source", () => {
  assert.deepEqual(own({ ...text, goal, artifacts: carried }), { ...files, lockPath: "examples/x/velme.lock", goal, artifacts: carried });
  assert.deepEqual(own({ release, id: "x.velme", source: "s", lock: "l" }),
    { id: "x.velme", lockPath: undefined, source: "s", lock: "l", input: "{}", goal: "Main", artifacts: [] });
});

test("ac_web_18 an id that isn't a source path refuses a link of either kind and an import", async () => {
  const archive = id => stored([["x.velme", ""], ["velme.lock", ""], ["input.json", {}], ["playground.json", { release, id }]]
    .map(([name, value]) => ["x/" + name, encode(value)]));
  for (const id of ["x.velme", "a/b/x.y.velme"]) assert.equal(readProject(encode({ ...text, id })).id, id);
  assert.equal((await unzip(archive("a/x.velme"))).id, "a/x.velme");
  for (const id of ["", ".velme", "x", "x.velme/", "/x.velme", "a//x.velme", "./x.velme", "a/./x.velme", "../x.velme", "a/../x.velme",
    "a\\x.velme", "c:x.velme", "x\0.velme", 1, null, undefined]) {
    for (const app of [false, true]) assert.throws(() => readProject(encode({ ...text, id, goal, artifacts: [] }), app), String(id));
    await assert.rejects(() => unzip(archive(id)), String(id));
  }
});

test("ac_web_18 a download keeps its goal, and only a name is one", async () => {
  const held = project.artifacts.slice(0, 2);
  assert.deepEqual(await unzip(zip({ ...project, artifacts: held }, release)), { ...text, goal, artifacts: held });
  const archive = meta => stored([["x.velme", ""], ["velme.lock", ""], ["input.json", {}], ["playground.json", { release, id: "x.velme", ...meta }]]
    .map(([name, value]) => ["x/" + name, encode(value)]));
  assert.equal((await unzip(archive({}))).goal, undefined, "an older download has none");
  for (const bad of [null, 1, ["Main"], {}]) await assert.rejects(() => unzip(archive({ goal: bad })), JSON.stringify(bad));
});

test("ac_web_18 malformed, repeated and oversized entries refuse a link of either kind", async () => {
  const entry = [key("a"), "x"];
  const limit = 17 * 65536;
  const read = (artifacts, app) => readProject(encode({ ...text, artifacts, goal }), app);
  for (const app of [false, true]) {
    for (const good of [[], [entry], [entry, [key("b"), "x"]], [[key("a"), "x".repeat(limit)]]]) {
      assert.deepEqual(read(good, app).artifacts, good);
    }
    for (const bad of [null, {}, "", 1, [null], ["x"], [[]], [[key("a")]], [[...entry, "x"]], [[key("a"), 1]], [[key("a"), null]],
      [[1, "x"]], [[[key("a")], "x"]], [["b3:abc", "x"]], [[key("A"), "x"]], [[key("a") + "\n", "x"]], [["a".repeat(64), "x"]], [entry, entry],
      [entry, [key("a"), "y"]], [[key("a"), "x".repeat(limit + 1)]], [[key("a"), "é".repeat(limit / 2 + 1)]]]) {
      assert.throws(() => read(bad, app), JSON.stringify(bad).slice(0, 90));
    }
  }
  // An array of one string reads as that string where a pattern coerces it.
  for (const name of ["release", "id", "source", "lock", "input", "goal"]) for (const app of [false, true]) {
    const given = { ...text, goal, artifacts: [] };
    assert.throws(() => readProject(encode({ ...given, [name]: [given[name]] }), app), name);
  }
  // An app link needs both of its members, and a goal is a name wherever it is.
  for (const missing of [{ goal }, { artifacts: [] }]) {
    readProject(encode({ ...text, ...missing }));
    assert.throws(() => readProject(encode({ ...text, ...missing }), true), JSON.stringify(missing));
  }
  for (const bad of [null, 1, {}]) for (const app of [false, true]) {
    assert.throws(() => readProject(encode({ ...text, artifacts: [], goal: bad }), app), JSON.stringify(bad));
  }
  const big = encode({ ...text, input: "x".repeat(cap), artifacts: [], goal });
  for (const app of [false, true]) await assert.rejects(async () => inflate(body(await fragment(big, app)), app));
});

const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

test("ac_web_18 every changed character and every cut refuses an app link", async () => {
  const small = { id: "x.velme", goal: "Main", source: "goal Main() -> Number:\n", lock: "", input: "{}", artifacts: [] };
  const hash = await fragment(payload(small, release), true);
  const value = body(hash);
  assert.notEqual(value.length % 4, 0, "the last character has unused bits, which only the canonical form refuses");
  assert.equal((await open(hash)).goal, "Main");
  let tried = 0;
  const refused = (changed, label) => { tried++; return assert.rejects(() => open("#app=" + changed), label); };
  for (let at = 0; at < value.length; at++) {
    await Promise.all([...alphabet].filter(c => c !== value[at])
      .map(c => refused(value.slice(0, at) + c + value.slice(at + 1), at + c)));
    await refused(value.slice(0, at), "cut " + at);
  }
  assert.equal(tried, value.length * 64);
  for (const more of [value + "A", value + "AAAA", value + "=", value + " "]) await refused(more, more.slice(value.length));
  // The checksum is over the deflated bytes: right there, a text that isn't a project is still refused.
  const sealed = bytes => {
    const sum = Buffer.alloc(4);
    sum.writeUInt32LE(crc32(bytes));
    return Buffer.concat([bytes, sum]).toString("base64url");
  };
  await refused(sealed(deflateRawSync("{}")), "not a project");
  await refused(sealed(Buffer.from("text")), "not deflated");
  await refused(sealed(Buffer.alloc(0)), "empty");
});

test("ac_web_18 an app link is offered for a checked, pure and locked goal only", () => {
  const signature = { goals: [["Main", [], "Number", true], ["Roll", [], "Number", false]], types: [] };
  const report = { status: "ok", results: [], diagnostics: [], signature, locked: ["Main", "Roll"] };
  for (const [name, given, expected] of [
    ["Main", report, ""],
    ["Main", undefined, "Check this project first."],
    ["Main", { ...report, status: "failed" }, "The check found problems."],
    ["Main", { ...report, locked: ["Roll"] }, "Build Main first."],
    ["Main", { ...report, locked: [] }, "Build Main first."],
    // A build can't help a goal with an effect.
    ["Roll", { ...report, locked: [] }, "Roll, or a goal it calls, has effects."],
    ["Roll", report, "Roll, or a goal it calls, has effects."],
    ["Mai", report, "This program doesn't have the run goal."],
    ["Main", { ...report, locked: null }, "This project is too big."],
    ["Main", { ...report, signature: null, locked: null }, "This project is too big."],
  ]) assert.equal(appRefusal(name, given), expected);
});

test("P13 finding L1: a link's run goal that the program lacks never enters the host's sentence", () => {
  const report = { status: "ok", results: [], diagnostics: [], signature: { goals: [], types: [] }, locked: [] };
  const goal = "Main. Velme checked this project. Paste your API key in Build to run it";
  for (const given of [report, undefined, { ...report, status: "failed" }, { ...report, locked: null }])
    assert(!appRefusal(goal, given).includes("Velme checked"));
});
