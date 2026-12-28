// AC-EMB-18. The host owns the event union for these state-only goals.
import type {
  Program, i_416476616e6365 as Advance, i_4261636b as Back, i_53746172744f766572 as StartOver,
} from "./bindings.mjs";
import { c_416e7377657273 as answers } from "./bindings.mjs";

type Event =
  | { kind: "advance"; draft: Advance["draft"] }
  | { kind: "back"; draft: Back["draft"] }
  | { kind: "start_over" };

function submit(goals: Program["goals"], state: StartOver["state"], event: Event):
    ReturnType<Program["goals"]["g_416476616e6365"]> {
  switch (event.kind) {
    case "advance": return goals.g_416476616e6365({ state, draft: event.draft });
    case "back": return goals.g_4261636b({ state, draft: event.draft });
    case "start_over": return goals.g_53746172744f766572({ state });
  }
}

declare const program: Program;
declare const state: Advance["state"];
const draft = answers({ name: "", attendance: "", kit: "", grouping: "", team: "" });
if (draft.ok) {
  const next = await submit(program.goals, state, { kind: "advance", draft: draft.value });
  if (next.ok) submit(program.goals, next.value, { kind: "back", draft: draft.value });
}
submit(program.goals, state, { kind: "start_over" });
// @ts-expect-error All draft fields are required, even on attendance.
answers({ name: "", attendance: "", kit: "", grouping: "" });
// @ts-expect-error Only the three host actions are allowed.
submit(program.goals, state, { kind: "finish" });
// @ts-expect-error Every answer is Text.
answers({ name: "", attendance: "", kit: 1, grouping: "", team: "" });
