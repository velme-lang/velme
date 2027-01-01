// A drafted condition in English (R-DRAFT-09, R-DRAFT-17). The words are the host's, made from the parsed tree, never
// the model's. Anything this doesn't know gives nothing, and the host shows the item's source instead, so no part is
// ever left out. The names and texts in the words are the draft's, so they are still untrusted.
import type { Expr } from "./draft.ts";

export type Types = { t: string; of?: number; name?: string }[];

const scalars: Record<string, string> = { Number: "a number", Text: "text", Date: "a date", Boolean: "true or false", Nothing: "nothing" };

/** The type at a place in the draft's `types`. */
export function typeWords(types: Types, at: number, depth = 0): string | undefined {
  const type = types[at];
  if (!type || depth > 64) return;
  if (Object.hasOwn(scalars, type.t)) return scalars[type.t];
  if (type.t === "Record" || type.t === "Domain") return type.name;
  const of = type.of === undefined ? undefined : typeWords(types, type.of, depth + 1);
  if (of === undefined) return;
  // "a list of a date or nothing" is the list that may be missing, so items that may be are set apart.
  if (type.t === "List") return "a list of " + (types[type.of!].t === "Optional" ? "(" + of + ")" : of);
  return type.t === "Optional" ? of + " or nothing" : undefined;
}

const isDate = (types: Types, at: number): boolean => {
  const type = types[at];
  return type?.t === "Date" || type?.t === "Optional" && isDate(types, type.of!);
};

// One phrase for each number of arguments, and every phrase has every one of them.
const builtins: Record<string, string[]> = {
  length: ["the length of {0}"], is_empty: ["{0} is empty"], maximum: ["the largest of {0}"], minimum: ["the smallest of {0}"],
  sum: ["the sum of {0}"], contains: ["", "{0} contains {1}"],
  get: ["", "the entry for {1} in {0}", "the entry for {1} in {0}, or {2} if there is none"],
  keys: ["the keys of {0}"], values: ["the values of {0}"], entries: ["the entries of {0}"],
  abs: ["{0} without its sign"], floor: ["{0} rounded down"], ceil: ["{0} rounded up"],
  round: ["{0} rounded to a whole number", "{0} rounded to {1} decimal places", "{0} rounded to {1} decimal places, using {2}"],
  clamp: ["", "", "{0} kept between {1} and {2}"], pow: ["", "{0} to the power of {1}"], concat: ["", "{0} followed by {1}"],
  to_text: ["{0} written as text"], trim: ["{0} without the spaces at its ends"],
  lower: ["{0} in lower case"], upper: ["{0} in upper case"], replace: ["", "", "{0} with {1} replaced by {2}"],
  starts_with: ["", "{0} starts with {1}"], ends_with: ["", "{0} ends with {1}"], join: ["", "{0} joined with {1} between them"],
  split_csv: ["the fields of the CSV line {0}"], parse_number: ["the number written in {0}, read leniently"],
  at: ["", "item {1} of {0}, counting from 0, where a negative position counts from the end"],
  slice: ["", "the items of {0} from position {1}, counting from 0, where a negative position counts from the end",
    "the items of {0} from position {1} up to but not including {2}, counting from 0, where a negative position counts from the end"],
  to_fixed: ["", "{0} written with {1} decimal places"], range: ["the whole numbers from 0 up to but not including {0}"],
  random: ["", "a random number from seed {0} and position {1}"], decode_json: ["the JSON in {0}, or nothing"],
  encode_json: ["{0} written as JSON", "{0} written as JSON, using {1}"],
  json_items: ["the JSON items in {0}, or nothing"], json_field: ["", "the JSON field {1} in {0}, or nothing"], split: ["", "{0} split at each {1}"], to_number: ["the number written in {0}, or nothing"],
  header: ["", "the header {1} of {0}"], date: ["", "", "the date with year {0}, month {1} and day {2}"],
  parse_date: ["the date written in {0}, or nothing", "the date written in {0} as {1}, or nothing"],
  format_date: ["", "{0} written as {1}"], add_days: ["", "the date {1} days after {0}"],
  add_months: ["", "the date {1} months after {0}"], add_years: ["", "the date {1} years after {0}"],
  days_between: ["", "the number of days from {0} to {1}"], months_between: ["", "the number of whole months from {0} to {1}"],
  years_between: ["", "the number of whole years from {0} to {1}"], weekday: ["the weekday of {0}, where Monday is 0"],
  end_of_month: ["the last day of the month of {0}"],
};
// Phrases that are true or false by themselves, which a comparison can't hold bare.
const predicates = new Set(["is_empty", "contains", "starts_with", "ends_with"]);

const operators: Record<string, string> = { or: "or", and: "and", eq: "is", not_eq: "is not", lt: "is less than",
  lt_eq: "is at most", gt: "is more than", gt_eq: "is at least", add: "plus", sub: "minus", mul: "times", div: "divided by" };
const dated: Record<string, string> = { lt: "is before", lt_eq: "is on or before", gt: "is after", gt_eq: "is on or after" };
const comparisons = new Set(["eq", "not_eq", "lt", "lt_eq", "gt", "gt_eq"]);
// A chain of one of these reads the same however it is grouped from the left.
const chains = new Set(["and", "or", "add", "mul"]);

/** `of` says where a part stands: in a binary operator, on its left or right, or `null` for any other place. */
type Place = { op: string; side: "left" | "right" } | "top" | null;

/** The expression in words, or nothing when a part of it isn't known. */
export function words(expr: Expr, types: Types, place: Place = "top", depth = 0): string | undefined {
  if (depth > 256 || !expr || typeWords(types, expr.type) === undefined) return;
  const part = (child: unknown, at: Place = null) => words(child as Expr, types, at, depth + 1);
  // Names are identifiers, and a part that isn't one of the plain ones is kept apart by parentheses.
  const grouped = (text: string | undefined, bare: boolean) => text === undefined ? undefined : bare || place === "top" ? text :
    "(" + text + ")";
  const parts = (list: unknown) => {
    const out = (list as unknown[]).map(item => part(item));
    return out.includes(undefined) ? undefined : out as string[];
  };
  const named = (list: unknown) => {
    const out = (list as { name: string; value: Expr }[]).map(({ name, value }) => [name, part(value)]);
    return out.some(([, value]) => value === undefined) ? undefined : out.map(([name, value]) => name + ": " + value);
  };
  const beside = typeof place === "string" ? undefined : place ?? undefined;
  const compared = !!beside && comparisons.has(beside.op);
  switch (expr.kind) {
    case "number": return expr.text as string;
    case "text": return JSON.stringify(expr.value);
    case "date": return expr.value as string;
    case "boolean": return expr.value ? "true" : "false";
    case "nothing": return "nothing";
    case "result": return "the result";
    case "value": return "the value";
    case "input": case "binding": case "item": case "variable": return expr.name as string;
    case "list": {
      const items = parts(expr.items);
      return items && (items.length ? "[" + items.join(", ") + "]" : "an empty list");
    }
    case "record": {
      const fields = named(expr.fields);
      return fields && grouped("a " + expr.name + " with " + fields.join(", "), false);
    }
    case "field": {
      const of = part(expr.of);
      return of === undefined ? undefined : of + "’s " + expr.name;
    }
    case "each_field": {
      const of = part(expr.of);
      return grouped(of === undefined ? undefined : "the " + expr.name + " of each item in " + of, false);
    }
    case "decode_json": {
      const text = part(expr.text);
      const as = typeWords(types, expr.target as number);
      return grouped(text === undefined || as === undefined ? undefined : "the JSON in " + text + " read as " + as + ", or nothing", false);
    }
    case "builtin": {
      const args = parts(expr.args);
      const name = expr.name as string;
      const phrase = args && Object.hasOwn(builtins, name) ? builtins[name][args.length - 1] : "";
      if (!phrase) return;
      // A phrase that holds "and" or a comma reads into what follows it unless it is set apart.
      return grouped(phrase.replace(/\{(\d)\}/g, (_, index) => args![Number(index)]),
        compared && !predicates.has(name) && !/ and |, /.test(phrase));
    }
    case "unary": {
      const of = part(expr.of);
      const word = expr.op === "neg" ? "the negative of " : expr.op === "not" ? "not " : undefined;
      return grouped(of === undefined || !word ? undefined : word + of, false);
    }
    case "binary": {
      const op = expr.op as string;
      if (!Object.hasOwn(operators, op)) return;
      const left = part(expr.left, { op, side: "left" });
      const right = part(expr.right, { op, side: "right" });
      if (left === undefined || right === undefined) return;
      const word = Object.hasOwn(dated, op) && isDate(types, (expr.left as Expr).type) ? dated[op] : operators[op];
      // Arithmetic binds tighter than a comparison, and a comparison tighter than "and" and "or", as they are read.
      const bare = !!beside && (comparisons.has(op) && (beside.op === "and" || beside.op === "or") ||
        !comparisons.has(op) && op !== "and" && op !== "or" && comparisons.has(beside.op) ||
        chains.has(op) && beside.op === op && beside.side === "left");
      return grouped(left + " " + word + " " + right, bare);
    }
    case "is_empty": case "is_whole": {
      const of = part(expr.of);
      const tail = expr.kind === "is_empty" ? (expr.negated ? "is not empty" : "is empty") :
        (expr.negated ? "is not a whole number" : "is a whole number");
      return grouped(of === undefined ? undefined : of + " " + tail,
        !!beside && (beside.op === "and" || beside.op === "or"));
    }
    case "if": {
      const condition = part(expr.condition);
      const then = part(expr.then);
      return grouped(condition === undefined || then === undefined ? undefined : "if " + condition + ", then " + then, false);
    }
    case "quantified": {
      const list = part(expr.list);
      const has = part(expr.has);
      const which = expr.quantifier === "every" ? "for every " : expr.quantifier === "some" ? "for at least one " : undefined;
      return grouped(list === undefined || has === undefined || !which ? undefined :
        which + expr.variable + " in " + list + ": " + has, false);
    }
  }
}

type Shape = { kind: "record"; fields: Field[]; where?: Expr } | { kind: "one_of"; members: string[] } |
  { kind: "where"; base: number; where: Expr };
type Field = { name: string; type: number };
type Declared = { name: string; source: string | null; shape: Shape }[];
type Call = { name: string; callee: string; for?: { item: string; list: Expr }; args: { name: string; value: Expr }[] };
type Goal = { inputs: Field[]; result: number; reaches: string[]; calls: Call[] };

/** What a goal's card says: its inputs, result and calls, and every type it reaches. Nothing when any part isn't known. */
export function goalWords({ inputs, result, reaches, calls }: Goal, types: Types, declared: Declared) {
  let known = true;
  const need = (text: string | undefined) => {
    if (text === undefined) known = false;
    return text ?? "";
  };
  const named = (fields: Field[]) => fields.map(({ name, type }) => name + ": " + need(typeWords(types, type)));
  const out = {
    inputs: named(inputs),
    result: need(typeWords(types, result)),
    calls: calls.map(call => {
      const each = call.for ? "for each " + call.for.item + " in " + need(words(call.for.list, types, null)) + ", " : "";
      const args = call.args.map(({ name, value }) => name + ": " + need(words(value, types, null)));
      return call.name + ": " + each + "ask " + call.callee + (args.length ? " with " + args.join(", ") : "");
    }),
    types: reaches.map(name => {
      const type = declared.find(item => item.name === name);
      if (!type) return { name, head: "", lines: [need(undefined)] };
      const { shape } = type;
      // Quoted, so that a comma or a member called "no value" can't be read as something else.
      const lines = shape.kind === "one_of" ? ["one of " + shape.members.map(member => JSON.stringify(member)).join(", ")] :
        shape.kind === "record" ? named(shape.fields) : [need(typeWords(types, shape.base))];
      if (shape.kind !== "one_of" && shape.where) lines.push("only when " + need(words(shape.where, types)));
      return { name, head: shape.kind === "record" ? "a record with" : "", lines, builtIn: type.source === null };
    }),
  };
  return known ? out : undefined;
}

/** What a goal's card shows when a part has no words: the goal's source, and that of every type it reaches, since
 * confirming the goal accepts them too (R-DRAFT-17). A built-in type has none, so its name and fields stand for it. */
export function goalSources(source: string, reaches: string[], types: Types, declared: Declared) {
  return [source, ...reaches.map(name => {
    const type = declared.find(item => item.name === name);
    if (type?.source != null) return type.source;
    const fields = type?.shape.kind === "record" ? type.shape.fields : [];
    return [name, ...fields.map(field => "    " + field.name + ": " + (typeWords(types, field.type) ?? "?"))].join("\n");
  })];
}
