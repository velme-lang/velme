// A draft in the page (R-WEB-19): plain data and pure steps. The reply waits here, outside the project, and an item
// enters the source only once the user confirms it. Nothing here asks the Worker or knows the project. Every string of a
// draft is untrusted text.
import { read as parse } from "./form.ts";
import { parseExact } from "./project.ts";
import type { Signature, SignatureNode, SignatureType } from "./state.ts";
import { safe } from "./selection.ts";
import { words } from "./words.ts";

/** What a draft was read from. The Worker reads it again each time it assembles (R-DRAFT-10). */
export type From = { reply: string; sample?: string; signature?: string };
/** New values of one example, each as JSON source text: a number that passed through a double could lose digits. */
export type Edit = { inputs?: Record<string, string>; expected?: string };
/** What the parts of a draft hold is R-DRAFT-17's table. A `type`, `result` or `of` is a place in `types`. */
export type Expr = { kind: string; type: number; [member: string]: unknown };
type Named = { name: string; type: number };
export type Finding = { code: string; severity: string; message: string; notes?: string[]; help?: string };
export type Diagnostic = Finding & { item: string | null; related: { item?: string; message: string }[];
  span: { start: number; end: number; line: number; column: number } };
export type GoalContent = { kind: "goal"; name: string; goal_kind: "leaf" | "composite" | "wired"; plan: string | null;
  inputs: Named[]; result: number; reaches: string[]; after: string[];
  calls: { name: string; goal: string; callee: string; for?: { item: string; list: Expr };
    args: { name: string; value: Expr }[]; source: string }[] };
export type CheckContent = { kind: "check"; goal: string; condition: Expr };
/** A number a double can't hold is a raw token here (`parseExact`), which `JSON.stringify` writes with every digit. */
export type ExampleContent = { kind: "example"; goal: string; inputs: Record<string, unknown>; expected: unknown };
export type Item = { id: string; source: string; warnings: Finding[];
  marks: { mark: "sample_lines" | "hidden_characters"; lines?: number[] }[]; content: GoalContent | CheckContent | ExampleContent };
type Shape = { kind: "record"; fields: Named[]; where?: Expr } | { kind: "one_of"; members: string[] } |
  { kind: "where"; base: number; where: Expr };
/** What the Worker says of a reply. */
export type Read = {
  draft: { root: string; items: Item[]; types: { t: string; of?: number; name?: string }[];
    declared: { name: string; source: string | null; shape: Shape }[] };
  assembled: Assembled;
};
export type Assembled = { source: string; diagnostics: Diagnostic[] };

export type Draft = Read["draft"] & Assembled & {
  from: From;
  /** The source with no item in it. */
  header: string;
  /** The user's word on each item. One that has none is waiting. */
  decided: Readonly<Record<string, "confirmed" | "rejected">>;
  /** Kept while an example waits, and in the source only while it is confirmed. */
  edits: Readonly<Record<string, Edit>>;
  /** Examples the user added after a build, in the order of adding them (R-DRAFT-23). */
  added: readonly Added[];
};
/** An example of the goal with this id. Every value is JSON source text, as in `Edit`. */
export type Added = { goal: string; inputs: Record<string, string>; expected: string };
/** Why a step can't be taken. `input` is the value it is about, `null` for the expected one. */
export type Refusal = { message: string; goals?: string[]; input?: string | null };
type Step = Draft | Refusal;
export const isRefusal = (step: Step): step is Refusal => "message" in step;

export function begin(from: From, { draft, assembled }: Read): Draft {
  return { ...draft, ...assembled, from, header: assembled.source, decided: {}, edits: {}, added: [] };
}

/** Every item back to waiting, for a source that is the header alone again. Edits are kept, and what was added goes with
 * its goal. */
export const restart = (draft: Draft): Draft => ({ ...draft, source: draft.header, diagnostics: [], decided: {}, added: [] });

export const isAdded = (id: string) => id.includes(".added");

export function stateOf({ decided }: Draft, id: string) {
  return Object.hasOwn(decided, id) ? decided[id] : isAdded(id) ? "confirmed" : "waiting";
}

const object = (members: [string, string][]) =>
  "{" + members.map(([name, text]) => JSON.stringify(name) + ":" + text).join(",") + "}";

export const hiddenNotice = "It holds characters that show as nothing.";

/** Inspect decoded values, including one layer of JSON inside a text, as on drafted cards. */
export function hiddenCharacters(...texts: string[]): boolean {
  const hidden = (text: string) => /\p{Default_Ignorable_Code_Point}/u.test(safe(text));
  function holds(value: unknown): boolean {
    if (typeof value === "string") {
      if (hidden(value)) return true;
      if (/^\s*[[{"]/.test(value)) {
        try {
          JSON.parse(value);
          // Inspect keys and values before repeated keys can hide earlier strings.
          return value.match(/"(?:[^"\\]|\\.)*"/gs)?.some(token => hidden(JSON.parse(token))) ?? false;
        } catch {
          return false;
        }
      }
    }
    return !!value && typeof value === "object" && Object.values(value).some(holds);
  }
  return texts.some(text => {
    try {
      return holds(JSON.parse(text));
    } catch {
      return hidden(text);
    }
  });
}

/** The added examples as items, each with the id the Worker gives it: `g0.added0` for the first of `g0`. */
function addedItems({ added }: Draft): Item[] {
  const count: Record<string, number> = {};
  return added.map(({ goal, inputs, expected }) => {
    count[goal] = (count[goal] ?? -1) + 1;
    return { id: goal + ".added" + count[goal], source: "", warnings: [],
      marks: hiddenCharacters(expected, ...Object.values(inputs)) ? [{ mark: "hidden_characters" }] : [],
      content: { kind: "example", goal, inputs: parseExact(object(Object.entries(inputs))), expected: parseExact(expected) } };
  });
}

/** Everything the draft view has a card for: the draft's items, and after each goal's own the examples added to it. */
export function cardsOf(draft: Draft) {
  const added = addedItems(draft);
  return draft.items.flatMap((item, at) => {
    const next = draft.items[at + 1];
    return [item, ...next && goalOf(next) === goalOf(item) ? [] : added.filter(({ content }) => goalOf(item) === (content as ExampleContent).goal)];
  });
}

const find = (draft: Draft, id: string) => (isAdded(id) ? addedItems(draft) : draft.items).find(item => item.id === id);
const goalOf = ({ id, content }: Item) => content.kind === "goal" ? id : content.goal;
const unknown: Refusal = { message: "The draft has no such part." };

/** The goal's name. */
export function nameOf(draft: Draft, id: string) {
  const content = find(draft, id)?.content;
  return content?.kind === "goal" ? content.name : id;
}

/** What the page calls an item: "Goal G", "Check 1 of G", "Example 2 of G" or "Example 1 you added to G". The name is
 * the draft's text. */
export function titleOf(draft: Draft, { id, content }: Item) {
  if (content.kind === "goal") return "Goal " + content.name;
  if (isAdded(id)) return "Example " + (Number(id.split(".added")[1]) + 1) + " you added to " + nameOf(draft, content.goal);
  return (content.kind === "check" ? "Check " : "Example ") + (Number(id.split(/check|example/)[1] ?? 0) + 1) +
    " of " + nameOf(draft, content.goal);
}

/** An example's change that is open and not saved (R-WEB-20). */
export type Editing = { signature: Signature; answer: string; inputs: string; expected: string };

/** The item enters the source, with its edit. There is no way to confirm more than one at a time (D-377). */
export function confirm(draft: Draft, id: string): Step {
  const item = find(draft, id);
  if (!item) return unknown;
  if (stateOf(draft, id) === "confirmed") return draft;
  const needed = item.content.kind === "goal" ? item.content.after : [item.content.goal];
  const goals = needed.filter(goal => stateOf(draft, goal) !== "confirmed").map(goal => nameOf(draft, goal));
  if (goals.length) return { message: `Confirm ${goals.join(" and ")} first.`, goals };
  return { ...draft, decided: { ...draft.decided, [id]: "confirmed" } };
}

// The draft without the user's word on the item, on every confirmed item that rests on it, and without what was added to
// a goal among them.
function withdraw(draft: Draft, { id, content }: Item): Draft {
  const goals = new Set(content.kind === "goal" ? [id] : []);
  const left = new Set([id]);
  // A goal is listed after the ones it calls and before its own checks and examples (R-DRAFT-10), so one pass finds all.
  for (const item of draft.items) {
    if (item.content.kind === "goal" && item.content.after.some(goal => goals.has(goal))) goals.add(item.id);
    if (goals.has(goalOf(item)) && stateOf(draft, item.id) === "confirmed") left.add(item.id);
  }
  return { ...draft, decided: Object.fromEntries(Object.entries(draft.decided).filter(([item]) => !left.has(item))),
    added: draft.added.filter(({ goal }) => !goals.has(goal)) };
}

export function reject(draft: Draft, id: string): Step {
  const item = find(draft, id);
  if (!item) return unknown;
  if (stateOf(draft, id) === "rejected") return draft;
  const left = withdraw(draft, item);
  return { ...left, decided: { ...left.decided, [id]: "rejected" } };
}

/** The item waits again, whether it was confirmed or rejected. */
export function undo(draft: Draft, id: string): Step {
  const item = find(draft, id);
  if (!item) return unknown;
  return stateOf(draft, id) === "waiting" ? draft : withdraw(draft, item);
}

/** These examples come last in their goals. One that is there already changes nothing. */
export function add(draft: Draft, examples: Added[]): Step {
  const added = [...draft.added];
  for (const example of examples) {
    if (stateOf(draft, example.goal) !== "confirmed") return { message: `Confirm ${nameOf(draft, example.goal)} first.` };
    for (const [name, text] of [...Object.entries(example.inputs), [null, example.expected] as const]) {
      if (!isJson(text)) return { message: "This isn't a JSON value.", input: name };
    }
    if (!added.some(held => JSON.stringify(held) === JSON.stringify(example))) added.push(example);
  }
  return added.length === draft.added.length ? draft : { ...draft, added };
}

/** Takes back the added example with this id. */
export function remove(draft: Draft, id: string): Step {
  const at = addedItems(draft).findIndex(item => item.id === id);
  return at < 0 ? unknown : { ...draft, added: draft.added.filter((_, index) => index !== at) };
}

/** The goal the project runs. The root goal's name is untrusted text of the draft until that goal is confirmed. */
export const runGoal = (draft: Draft) => stateOf(draft, draft.root) === "confirmed" ? nameOf(draft, draft.root) : "Main";

// Whether the Worker reads this text as one JSON value. `JSON.parse` also takes half of a surrogate pair, more than the
// 127 levels the Worker's reader does (5 of them are the request's own), and names that reader keeps for itself. Any of
// them would fail the whole request.
function isJson(text: unknown) {
  if (typeof text !== "string") return false;
  try {
    JSON.parse(text);
    let depth = 0;
    // The text, because a repeated key hides the earlier value from what `JSON.parse` returns.
    for (const [token, string, key] of text.matchAll(/("[^"\\]*(?:\\.[^"\\]*)*")(\s*:)?|[[\]{}]/g)) {
      if (string) {
        const value: string = JSON.parse(string);
        if (/\p{Surrogate}/u.test(value) || key && value.startsWith("$serde_json::private::")) return false;
      } else if (token === "[" || token === "{") {
        if (++depth > 120) return false;
      } else depth--;
    }
    return true;
  } catch { return false; }
}

/** The example's edit is now this one. What it leaves out stays as drafted, so an empty one removes the edit. */
export function edit(draft: Draft, id: string, { inputs = {}, expected }: Edit): Step {
  const item = find(draft, id);
  if (!item) return unknown;
  const { content } = item;
  if (content.kind !== "example") return { message: "Only an example's values can be edited." };
  const values = Object.entries(inputs);
  for (const [name, text] of values) {
    if (!Object.hasOwn(content.inputs, name)) return { message: "The goal has no such input.", input: name };
    if (!isJson(text)) return { message: "This isn't a JSON value.", input: name };
  }
  if (expected !== undefined && !isJson(expected)) return { message: "This isn't a JSON value.", input: null };
  const { [id]: _, ...edits } = draft.edits;
  if (!values.length && expected === undefined) return { ...draft, edits };
  return { ...draft, edits: { ...edits, [id]: { inputs: Object.fromEntries(values), ...(expected !== undefined && { expected }) } } };
}

/** The request that reads a reply. */
export const reading = (from: From) => JSON.stringify({ read: from });

/** The request that assembles the confirmed items. Two drafts with the same one have the same source. */
export function assembling(draft: Draft) {
  const confirmed = draft.items.map(({ id }) => id).filter(id => stateOf(draft, id) === "confirmed");
  // `edit` let in only whole JSON values, so each is written as the user gave it.
  const edits = confirmed.filter(id => Object.hasOwn(draft.edits, id)).map((id): [string, string] => {
    const { inputs = {}, expected } = draft.edits[id];
    return [id, object([["inputs", object(Object.entries(inputs))], ...(expected === undefined ? [] :
      [["expected", expected] as [string, string]])])];
  });
  const added = draft.added.map(({ goal, inputs, expected }) => object([["goal", JSON.stringify(goal)],
    ["inputs", object(Object.entries(inputs))], ["expected", expected]]));
  return `{"assemble":{"from":${JSON.stringify(draft.from)},"confirmed":${JSON.stringify(confirmed)},"edits":${object(edits)}${
    added.length ? `,"added":[${added.join(",")}]` : ""}}}`;
}

/** What Velme says of an item in the source. Two examples that contradict each other both have it (R-DRAFT-15). */
export function diagnosticsOf(draft: Draft, id: string) {
  const example = (id?: string | null) => !!id && find(draft, id)?.content.kind === "example";
  return draft.diagnostics.filter(({ item, related }) => item === id ||
    example(id) && example(item) && related.some(other => other.item === id));
}

/** Whether the item's goal has calls, so its examples and checks are compared at its build at the earliest: no
 * diagnostics doesn't mean that they agree (R-DRAFT-15). */
export function comparedLater(draft: Draft, id: string) {
  const item = find(draft, id);
  const goal = item && find(draft, goalOf(item))?.content;
  return goal?.kind === "goal" && goal.calls.length > 0;
}

/** What the user must confirm before `source` may be built (D-377): each goal of the draft in it, and an example of each. */
export function unconfirmed(draft: Draft, source: string) {
  const present = new Set(Array.from(source.matchAll(/^goal\s+(\w+)/gm), match => match[1]));
  return draft.items.flatMap(({ id, content }) => {
    if (content.kind !== "goal" || !present.has(content.name)) return [];
    if (stateOf(draft, id) !== "confirmed") return [content.name];
    return draft.items.some(item => item.content.kind === "example" && item.content.goal === id &&
      stateOf(draft, item.id) === "confirmed") ? [] : ["an example of " + content.name];
  });
}

// A type of the draft as R-WEB-16 writes it, so that the run form's controls take it. None for a type this doesn't know.
function signatureType(draft: Draft, at: number, depth = 0): SignatureType | undefined {
  const type = draft.types[at];
  if (!type || depth > 64) return;
  if (["Number", "Text", "Date", "Boolean", "Nothing"].includes(type.t)) return type.t;
  if (type.t === "Record" || type.t === "Domain") return type.name === undefined ? undefined : ["ref", type.name];
  const of = signatureType(draft, type.of!, depth + 1);
  return of === undefined ? undefined : type.t === "List" ? ["list", of] : type.t === "Optional" ? ["optional", of] : undefined;
}

/** An example's values for the run form, with the user's edit in place of the drafted values unless `drafted` asks for
 * those. */
export function exampleForm(draft: Draft, id: string, drafted = false) {
  const content = find(draft, id)?.content;
  if (content?.kind !== "example") return;
  const edit = drafted ? undefined : draft.edits[id];
  const inputs = Object.entries(content.inputs).map(([name, value]) => [name, edit?.inputs?.[name] ?? JSON.stringify(value)]);
  return valuesForm(draft, { goal: content.goal, inputs: Object.fromEntries(inputs),
    expected: edit?.expected ?? JSON.stringify(content.expected) ?? "null" });
}

/** Values of a goal for the run form (R-WEB-17): a signature with the goals `inputs` and `answer`, and each one's input
 * text. */
export function valuesForm(draft: Draft, { goal: id, inputs, expected }: Added) {
  const goal = find(draft, id)?.content;
  if (goal?.kind !== "goal") return;
  const types: SignatureNode[] = [];
  for (const { name, source, shape } of draft.declared) {
    const field = (f: Named): [string, SignatureType] | undefined => {
      const type = signatureType(draft, f.type);
      return type === undefined ? undefined : [f.name, type];
    };
    if (shape.kind === "one_of") types.push([name, "oneOf", shape.members]);
    else {
      const condition = shape.where && (words(shape.where, draft.types) ?? source ?? "");
      const fields = shape.kind === "record" ? shape.fields.map(field) : undefined;
      const base = shape.kind === "where" ? signatureType(draft, shape.base) :
        fields!.includes(undefined) ? undefined : fields as [string, SignatureType][];
      if (base === undefined) return;
      types.push(shape.kind === "record" ? condition === undefined ? [name, "record", base as [string, SignatureType][]] :
        [name, "where", ["record", base as [string, SignatureType][]], condition] : [name, "where", base as SignatureType, condition!]);
    }
  }
  const params = goal.inputs.map(input => [input.name, signatureType(draft, input.type)] as [string, SignatureType | undefined]);
  const result = signatureType(draft, goal.result);
  if (result === undefined || params.some(([, type]) => type === undefined)) return;
  // The answer's field needs a name of its own: the two forms are on one card.
  let answer = "answer";
  while (goal.inputs.some(input => input.name === answer)) answer += "_";
  const signature: Signature = { types, goals: [["inputs", params as [string, SignatureType][], "Nothing", true],
    ["answer", [[answer, result]], "Nothing", true]] };
  const written = (members: [string, string][]) =>
    "{" + members.map(([name, text]) => JSON.stringify(name) + ": " + text).join(", ") + "}";
  return { signature, answer, inputs: written(goal.inputs.map(({ name }) => [name, Object.hasOwn(inputs, name) ? inputs[name] : "null"])),
    expected: written([[answer, expected]]) };
}
export type Values = NonNullable<ReturnType<typeof valuesForm>>;

/** Why a change can't be saved: which of its two boxes, and the value it is about if it is one. */
export type Unsaved = { message: string; box: "inputs" | "expected"; input?: string };

// The text of each member of a JSON object.
function read(text: string) {
  const { root } = parse(text);
  return new Map(root.t === "o" ? root.m.map(({ key, value }) => [key, text.slice(value.start, value.end)]) : []);
}

/** The text of each value in a form's box. A text that isn't one object with exactly these values is refused. */
export function members(box: Unsaved["box"], text: string, names: string[]): Map<string, string> | Unsaved {
  let made: ReturnType<typeof parse>;
  try { made = parse(text); } catch { return { message: "This isn't valid JSON.", box }; }
  const { root, repeated } = made;
  if (root.t !== "o") return { message: "This isn't a JSON object.", box };
  if (repeated !== undefined) return { message: "`" + repeated + "` appears twice in one object.", box };
  const found = read(text);
  const unknown = [...found.keys()].find(name => !names.includes(name));
  if (unknown !== undefined) return { message: "The goal has no value `" + unknown + "`.", box };
  const missing = names.find(name => !found.has(name));
  return missing === undefined ? found : { message: "Give a value for " + missing + ".", box, input: missing };
}

/** What the changed forms ask for: each value whose text differs from the drafted one, byte for byte. Nothing typed is
 * dropped. */
export function changed(draft: Draft, id: string, inputs: string, expected: string): Edit | Unsaved {
  const base = exampleForm(draft, id, true);
  if (!base) return { message: "The draft has no such part.", box: "inputs" };
  const was = read(base.inputs);
  const now = members("inputs", inputs, [...was.keys()]);
  if ("message" in now) return now;
  const answer = members("expected", expected, [base.answer]);
  if ("message" in answer) return answer;
  const out: Record<string, string> = {};
  for (const [name, text] of was) {
    if (now.get(name) !== text) out[name] = now.get(name)!;
  }
  const next = answer.get(base.answer)!;
  return { ...(Object.keys(out).length && { inputs: out }),
    ...(next !== read(base.expected).get(base.answer) && { expected: next }) };
}

/** A goal's run as the Workers say it (R-WEB-21), each value JSON text. */
export type Ran = { goal: string; inputs: string; answer: string };

/** A run as an example of its goal, or nothing for a goal the draft doesn't have. */
export function example(draft: Draft, { goal, inputs, answer }: Ran): Added | undefined {
  const item = draft.items.find(({ content }) => content.kind === "goal" && content.name === goal);
  return item && { goal: item.id, inputs: Object.fromEntries(read(inputs)), expected: answer };
}

/** The draft's item for a check of its source, counted there: a check that isn't confirmed isn't in the source. */
export function checkAt(draft: Draft, goal: string, check: number): Item | undefined {
  const { id } = draft.items.find(({ content }) => content.kind === "goal" && content.name === goal) ?? {};
  return draft.items.filter(({ id: item, content }) => content.kind === "check" && content.goal === id &&
    stateOf(draft, item) === "confirmed")[check];
}

/** A check that tested nothing (R-CLI-41), with its place in the goal and that of its part in the check, from 0. */
export type WeakCheck = { kind: string; span: { start: number; end: number }; check?: number; part?: number };
const weakReasons: Record<string, string> = { condition_never_true: "The “if” in it was never true.",
  list_always_empty: "The list in it was always empty." };

/** What the page says of a weak check: the check, in words when a draft has them and as its source text otherwise, and why.
 * A whole goal has no check. Nothing for a kind this doesn't know, since the kinds are an open set. */
export function weakWords({ kind, span, check, part }: WeakCheck, goal: string, source: string, draft?: Draft) {
  if (kind === "no_check_or_example") return { check: "", why: "It has no check and no example, so nothing says which answers are right." };
  if (!Object.hasOwn(weakReasons, kind)) return;
  const parts = (expr: Expr): Expr[] =>
    expr.kind === "binary" && expr.op === "and" ? [...parts(expr.left as Expr), ...parts(expr.right as Expr)] : [expr];
  const content = draft && check !== undefined ? checkAt(draft, goal, check)?.content : undefined;
  const expr = content?.kind === "check" ? parts(content.condition)[part ?? 0] : undefined;
  return { why: weakReasons[kind], check: expr && words(expr, draft!.types) ||
    new TextDecoder().decode(new TextEncoder().encode(source).slice(span.start, span.end)) };
}
