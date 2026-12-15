import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";

test("ac_web_04 lint rejects direct writes and aliased writable", () => {
  const result = spawnSync(process.execPath, ["lint.mjs", "tests/direct-write.ts"], { encoding: "utf8" });
  assert.equal(result.status, 1);
  for (const name of ["set", "update", "create"]) assert.ok(result.stderr.includes("direct store write " + name));
});

function fixture(name, expected) {
  const result = spawnSync(process.execPath, ["lint.mjs", "tests/" + name], { encoding: "utf8" });
  assert.equal(result.status, expected.length ? 1 : 0, result.stderr);
  assert.deepEqual(result.stderr.trim().split("\n").filter(Boolean).map(line => line.split(" ").at(-1)), expected);
}

test("ac_web_04 finding_1 host writers stay private", () => {
  fixture("host-write.ts", ["write", "record", "retain"]);
});

test("ac_web_04 finding_4 store references and Svelte bindings", () => {
  fixture("alias.ts", ["set", "set", "update"]);
  fixture("direct-write.svelte", ["set", "$s", "$s"]);
  fixture("non-store.svelte", []);
});
