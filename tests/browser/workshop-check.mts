// AC-EMB-18. Check the freshly generated declarations under NodeNext.
import type { Program, i_416476616e6365 as Advance } from "./bindings.mjs";
import { c_416e7377657273 as answers } from "./bindings.mjs";

declare const program: Program;
declare const state: Advance["state"];
const draft = answers({ name: "", attendance: "", kit: "", grouping: "", team: "" });
if (draft.ok) {
  const next = await program.goals.g_416476616e6365({ state, draft: draft.value });
  if (next.ok) program.goals.g_4261636b({ state: next.value, draft: draft.value });
}
program.goals.g_53746172744f766572({ state });
