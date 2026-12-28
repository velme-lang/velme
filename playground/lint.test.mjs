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

test("ac_web_07 adapter writes and dispatch bypasses", () => {
  fixture("adapter-write.ts", ["set", "update", "dispatch", "ShellLane", "settings", "split", "select", "select_row"]);
});

test("ac_web_07 finding_4 finding_5 dispatch discriminants in script and markup", () => {
  for (const name of ["dispatch-bypass.ts", "dispatch-bypass.svelte"]) {
    fixture(name, Array(name.endsWith(".ts") ? 9 : 3).fill("settings"));
  }
});

test("ac_emb_17 components cannot create ordered stores through aliases", () => {
  fixture("ordered-store.svelte", ["orderedStore", "orderedStore"]);
});
