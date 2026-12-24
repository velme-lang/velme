// The app view's pure parts (R-WEB-18): what it shows for a check, in the host's fixed words, and how a result is laid
// out. No program text is ever in a sentence here: the trusted frame holds only these.
import { shapes } from "./form.ts";
import { appBlock } from "./project.ts";
import { safe } from "./selection.ts";
import type { Report, Signature } from "./state.ts";

export const statement = "This app runs in your browser. Nothing you enter is sent. Velme didn't write it.";
export const ready = "Checked. Ready to run.";
export const otherRelease = "This app was made with another version of Velme and needs to be built again.";
const refusals = {
  problems: "The check found problems, so this app can't run.",
  big: "This app is too big to run here.",
  goal: "The program doesn't have the goal this app asks for.",
  effects: "This app's goal has effects, so it can't run as an app.",
  build: "This app's goal isn't built for these files, so it can't run.",
  unchecked: "The check didn't finish.",
};
const scalars = new Set(["number", "text", "boolean", "date", "choice"]);
export const rowLimit = 200;

/** The form's report, or the host's sentence for why there is no form, or neither while the check runs. `report` is of the
 * current source and lock. `retry` offers one more check. */
export function stage(goal: string, report: Report | undefined, checking: boolean, moved: boolean) {
  if (!report && checking) return {};
  const why = appBlock(goal, report);
  return why ? { refusal: moved ? otherRelease : refusals[why], retry: why === "unchecked" } : { report };
}

const json = JSON as JSON & { isRawJSON(value: unknown): value is { rawJSON: string } };
const plain = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value) && !json.isRawJSON(value);

/** A value as text. A number keeps its exact token. */
function shown(value: unknown): string {
  return value === null || value === undefined ? "No value" : json.isRawJSON(value) ? value.rawJSON :
    typeof value === "object" ? safe(JSON.stringify(value)) : safe(String(value));
}

/** The first lines of a long text, and how many are left out. */
export function capped(text: string) {
  const lines = text.split("\n");
  return { text: lines.slice(0, rowLimit).join("\n"), hidden: Math.max(0, lines.length - rowLimit) };
}

/** How to show a run's value of the goal's result type (R-WEB-18). */
export function layout(value: unknown, signature: Signature, goal: string) {
  const type = signature.goals.find(([name]) => name === goal)![2];
  const shape = shapes(signature)(type, 0, false);
  const item = shape.item;
  if (value === null) return { kind: "scalar" as const, value: shown(value) };
  if (shape.kind === "list" && item!.kind === "record" && Array.isArray(value) && value.every(plain)) {
    const columns = item!.fields!.map(([name]) => name);
    return { kind: "table" as const, columns: columns.map(safe), hidden: Math.max(0, value.length - rowLimit),
      rows: value.slice(0, rowLimit).map(row => columns.map(name => shown(row[name]))) };
  }
  // The download is the exact Text; what is shown goes through `safe`.
  if (shape.kind === "text" && typeof value === "string") return { kind: "text" as const, value, ...capped(safe(value)) };
  if (shape.kind === "record" && plain(value) && shape.fields!.every(([, field]) => scalars.has(field.kind))) {
    return { kind: "record" as const, entries: shape.fields!.map(([name]) => [safe(name), shown(value[name])]) };
  }
  if (scalars.has(shape.kind)) return { kind: "scalar" as const, value: shown(value) };
  return { kind: "json" as const, ...capped(safe(JSON.stringify(value, null, 2))) };
}
