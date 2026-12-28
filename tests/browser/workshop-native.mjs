import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { workshopPath, workshopSnapshot } from "../../apps/workshop/scripts/program.mjs";
import { routes } from "./workshop-cases.mjs";

const root = "examples/workshop";

export async function workshopFixture() {
  const snapshot = await workshopSnapshot(root);
  assert.deepEqual(snapshot.policy, { roots: ["Advance", "Back", "StartOver"] });
  return { ...snapshot, routes };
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
      const output = execFileSync(cli, ["run", join(root, workshopPath), "--locked", "--goal", goal, "--input", "-", "--json"],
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
