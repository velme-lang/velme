import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile, readdir } from "node:fs/promises";
import { join } from "node:path";
import { routes } from "./workshop-cases.mjs";

const root = "examples/workshop";
const path = "registration.velme";
const read = (file) => readFile(join(root, file), "utf8");

export async function workshopFixture() {
  const folder = ".velme/artifacts";
  const artifacts = [];
  for (const file of (await readdir(join(root, folder))).sort()) {
    if (file.endsWith(".json")) artifacts.push([file.slice(0, -5).replace("-", ":"), await read(join(folder, file))]);
  }
  const policy = JSON.parse(await read("policy.json"));
  assert.deepEqual(policy, { roots: ["Advance", "Back", "StartOver"] });
  return { path, source: await read(path), lock: await read("velme.lock"), artifacts, policy, routes };
}

function compare(state, expected, goal, index) {
  assert.deepEqual(state, expected, "native workshop " + goal + " case " + index);
}

export function nativeWorkshop(cli) {
  const bytes = [];
  for (const [initial, ...steps] of routes) {
    let state = initial;
    for (const { goal, draft, expected } of steps) {
      const input = draft ? { state, draft } : { state };
      const output = execFileSync(cli, ["run", join(root, path), "--locked", "--goal", goal, "--input", "-", "--json"],
        { input: JSON.stringify(input), timeout: 10000 });
      state = JSON.parse(output).results[0].result;
      const index = bytes.length + 1;
      compare(state, expected, goal, index);
      if (index === 1) {
        assert.throws(() => compare(state, { ...expected, page: "review" }, goal, index), assert.AssertionError);
      }
      // CLI JSON retains declaration order. Compact it to match the generated record codec.
      bytes.push(Array.from(new TextEncoder().encode(JSON.stringify(state))));
    }
  }
  assert.equal(bytes.length, 43, "workshop branch coverage");
  return bytes;
}
