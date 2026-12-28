// AC-EMB-18. Both hosts load the committed module against the staged runtime.
import { createRuntime } from "@velme/runtime";
import * as registration from "./workshop/bindings.mjs";

function unwrap(result) {
  if (!result.ok) throw Error("workshop " + JSON.stringify(result.failure));
  return result.value;
}

export async function workshop(wasm, build, snapshot, { policy, routes }) {
  const program = unwrap(await createRuntime(wasm, build).loadLocked(snapshot, registration.bindings, policy));
  try {
    const { goals } = program;
    const calls = {
      Advance: goals.g_416476616e6365,
      Back: goals.g_4261636b,
      StartOver: goals.g_53746172744f766572,
    };
    const actual = [];
    for (const [initial, ...steps] of routes) {
      let state = unwrap(registration.c_526567697374726174696f6e({
        ...initial, answers: unwrap(registration.c_416e7377657273(initial.answers)),
      }));
      for (const { goal, draft } of steps) {
        const input = draft ? { state, draft: unwrap(registration.c_416e7377657273(draft)) } : { state };
        state = unwrap(await calls[goal](input));
        actual.push(Array.from(unwrap(registration.encode_t_526567697374726174696f6e(state))));
      }
    }
    return actual;
  } finally {
    program.dispose();
  }
}
