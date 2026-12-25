// The run form (R-WEB-17): what the JSON input text shows as, and how one edit changes it. The text is the only stored
// value, and nothing here reads a number through JavaScript: an edit splices one value and leaves every other byte.
// The signature is display data from the Check report (R-WEB-16); only the Worker's decoder judges an input.
import type { Problem, Signature, SignatureNode, SignatureType } from "./state.ts";

export type Path = (string | number)[];
type Scalar = "number" | "text" | "boolean" | "date" | "choice";
type Shape = { kind: Scalar | "record" | "list" | "json"; optional?: boolean; conditions: string[]; members?: string[];
  fields?: [string, Shape][]; item?: Shape };
/** One control. `value` is what its field shows; `json` keeps a value the form has no control for. */
export type Field = { path: Path; id: string; name: string; kind: Shape["kind"]; optional: boolean; conditions: string[];
  state: "unset" | "null" | "value"; value: string; members: string[];
  /** The scalar a JSON field stands in for, and what a record, or a new row, starts as. */
  stands?: "text" | "number"; blank?: string; itemBlank?: string;
  children: Field[]; columns?: { name: string; conditions: string[] }[]; item?: Field["kind"]; itemOptional?: boolean;
  itemMembers?: string[]; hidden: number };
export type Form = { fields: Field[]; reason?: undefined } | { fields?: undefined; reason: string };

/** The first control on show in an open change. The box of the JSON text stays in the page while it is hidden. */
export const firstField = ".changes .run-form :is(input, textarea, select):not([hidden] *)";

export const rowLimit = 200;
export const sizeLimit = 16 * 1024 * 1024;
const depthLimit = 128;

type Json = { start: number; end: number } & ({ t: "o"; m: { key: string; at: number; value: Json }[] } |
  { t: "a"; i: Json[] } | { t: "s"; v: string } | { t: "n" | "b" | "0" });

const space = /[ \t\r\n]*/y;
const scalar = /-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?|true|false|null/y;
const numeric = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/;

/** Reads JSON keeping every token's place and repeated keys, which `JSON.parse` loses. Throws when malformed. */
export function read(text: string): { root: Json; repeated?: string } {
  let at = 0;
  let repeated: string | undefined;
  function take(pattern: RegExp) {
    pattern.lastIndex = at;
    const found = pattern.exec(text)?.[0];
    if (found !== undefined) at += found.length;
    return found;
  }
  // Scanned, not matched: a pattern overflows the regexp stack on a string with millions of escapes.
  function quote() {
    if (text[at] !== '"') return;
    for (let i = at + 1; i < text.length; i++) {
      const code = text.charCodeAt(i);
      if (code === 34) {
        const found = text.slice(at, i + 1);
        at = i + 1;
        return found;
      }
      if (code === 92) i++;
      else if (code < 32) return;
    }
  }
  function need(char: string) {
    take(space);
    if (text[at] !== char) throw Error("malformed");
    at++;
  }
  function next(char: string) {
    take(space);
    if (text[at] !== char) return false;
    at++;
    return true;
  }
  function value(depth: number): Json {
    if (depth > depthLimit) throw Error("deep");
    take(space);
    const start = at;
    if (next("{")) {
      const m: { key: string; at: number; value: Json }[] = [];
      const keys = new Set<string>();
      if (!next("}")) {
        do {
          take(space);
          const keyAt = at;
          const token = quote();
          if (token === undefined) throw Error("malformed");
          const key = JSON.parse(token) as string;
          if (keys.has(key)) repeated ??= key;
          keys.add(key);
          need(":");
          m.push({ key, at: keyAt, value: value(depth + 1) });
        } while (next(","));
        need("}");
      }
      return { t: "o", m, start, end: at };
    }
    if (next("[")) {
      const i: Json[] = [];
      if (!next("]")) {
        do i.push(value(depth + 1)); while (next(","));
        need("]");
      }
      return { t: "a", i, start, end: at };
    }
    const quoted = quote();
    if (quoted !== undefined) return { t: "s", v: JSON.parse(quoted) as string, start, end: at };
    const token = take(scalar);
    if (token === undefined) throw Error("malformed");
    return { t: token === "null" ? "0" : token === "true" || token === "false" ? "b" : "n", start, end: at };
  }
  const root = value(0);
  take(space);
  if (at !== text.length) throw Error("malformed");
  return { root, repeated };
}

const build = (path: Path, token: string) => path.reduceRight<string>((inner, step) =>
  typeof step === "number" ? "[" + inner + "]" : "{" + JSON.stringify(step) + ": " + inner + "}", token);

/** Puts `token` at `path`, or with none removes what is there. Every other value keeps its bytes. */
export function put(text: string, path: Path, token: string | undefined): string {
  const doc = text.trim() ? text : "{}";
  let node = read(doc).root;
  const splice = (start: number, end: number, value: string) => doc.slice(0, start) + value + doc.slice(end);
  for (let at = 0; at < path.length; at++) {
    if (node.t !== "o" && node.t !== "a") return text;
    const step = path[at];
    const holder: Json = node;
    const count = holder.t === "o" ? holder.m.length : (holder as { i: Json[] }).i.length;
    const nth = (k: number): { at: number; value: Json } | undefined => holder.t === "o" ? holder.m[k] :
      k < count ? { at: (holder as { i: Json[] }).i[k].start, value: (holder as { i: Json[] }).i[k] } : undefined;
    const index = node.t === "o" ? node.m.findIndex(member => member.key === step) : step as number;
    const entry = index < 0 ? undefined : nth(index);
    const last = at === path.length - 1;
    if (!entry) {
      if (token === undefined) return text;
      const added = build(path.slice(at + 1), token);
      const item = node.t === "o" ? JSON.stringify(step) + ": " + added : added;
      const end = count ? nth(count - 1)!.value.end : undefined;
      return end === undefined ? splice(node.start + 1, node.start + 1, item) : splice(end, end, ", " + item);
    }
    if (!last && (entry.value.t === "o" || entry.value.t === "a")) {
      node = entry.value;
      continue;
    }
    if (!last) return token === undefined ? text : splice(entry.value.start, entry.value.end, build(path.slice(at + 1), token));
    if (token !== undefined) return splice(entry.value.start, entry.value.end, token);
    if (count === 1) return splice(node.start + 1, node.end - 1, "");
    return index < count - 1 ? splice(entry.at, nth(index + 1)!.at, "") :
      splice(nth(index - 1)!.value.end, entry.value.end, "");
  }
  return text;
}

/** The token a control's text stands for, or none to leave the value out. A list item can't be left out, and an
 * optional Number, Date, closed set or JSON field with nothing in it is `null`. */
export function token(field: Pick<Field, "kind" | "path" | "members" | "optional">, value: string): string | undefined {
  const item = typeof field.path.at(-1) === "number";
  const unset = field.optional ? "null" : undefined;
  switch (field.kind) {
    case "text": return JSON.stringify(value);
    case "number": return value === "" ? unset ?? (item ? '""' : undefined) : numeric.test(value) ? value : JSON.stringify(value);
    case "date": return value === "" ? unset ?? (item ? '""' : undefined) : JSON.stringify(value);
    case "boolean": return value;
    case "choice": return value === "" ? unset : value === "null" ? "null" : JSON.stringify(field.members[Number(value.slice(1))]);
    default: {
      if (!value.trim()) return unset;
      try { if (read(value).repeated === undefined) return value; } catch {}
      return JSON.stringify(value);
    }
  }
}

/** What `No value` sends, and what clearing it sends: an empty Text or list, a new record, else still `null`. */
export function empty(field: Field, none: boolean): string | undefined {
  if (none) return "null";
  if (field.kind === "record") return field.blank;
  if (field.kind === "list") return "[]";
  return token(field, "");
}

/** What a JSON field standing in for a scalar writes, or none while its draft isn't one, so it keeps its place. */
export function stand(kind: "text" | "number", draft: string): string | undefined {
  try {
    const { t } = read(draft).root;
    if (t === "s" || t === "n" && kind === "number") return draft;
  } catch {}
}

/** The stored choice while the list still has it, else the first. */
export const pick = (members: string[], stored: string | undefined) =>
  members.includes(stored!) ? stored! : members[0];

/** `put` for a control's write: a group it has to create starts its optional fields as `null`. */
export function change(text: string, fields: Field[], path: Path, value: string | undefined): string {
  let list = fields;
  let next = text;
  if (value !== undefined) {
    for (const step of path.slice(0, -1)) {
      const field = list.find(item => item.path.at(-1) === step);
      if (!field) break;
      if (field.kind === "record" && field.state !== "value") next = put(next, field.path, field.blank);
      list = field.children;
    }
  }
  return put(next, path, value);
}

// A new record: its optional fields are there as `null`.
const blank = (shape: Shape) => "{" + shape.fields!.filter(([, type]) => type.optional)
  .map(([name]) => JSON.stringify(name) + ": null").join(", ") + "}";

const scalars = new Set(["number", "text", "boolean", "date", "choice"]);
const builtins: Record<string, Scalar> = { Number: "number", Text: "text", Boolean: "boolean", Date: "date" };

// Records nest two deep and a table's cells are scalars; anything further in is one JSON field.
export function shapes(signature: Signature) {
  const nodes = new Map<string, SignatureNode>(signature.types.map(node => [node[0], node]));
  const json = (): Shape => ({ kind: "json", conditions: [] });
  function group(fields: [string, SignatureType][], groups: number, inList: boolean): Shape {
    if (groups >= 2) return json();
    return { kind: "record", conditions: [], fields: fields.map(([name, type]) => [name, shape(type, groups + 1, inList)]) };
  }
  function shape(type: SignatureType, groups: number, inList: boolean, hops = 0): Shape {
    if (hops > 8) return json();
    if (typeof type === "string") return Object.hasOwn(builtins, type) ? { kind: builtins[type], conditions: [] } : json();
    if (type[0] === "optional") return { ...shape(type[1] as SignatureType, groups, inList, hops + 1), optional: true };
    if (type[0] === "list") {
      if (inList) return json();
      const item = shape(type[1] as SignatureType, 1, true);
      const flat = scalars.has(item.kind) ||
        item.kind === "record" && !item.optional && item.fields!.every(([, field]) => scalars.has(field.kind));
      return flat ? { kind: "list", conditions: [], item } : json();
    }
    const node = nodes.get(type[1] as string);
    if (!node) return json();
    if (node[1] === "record") return group(node[2], groups, inList);
    if (node[1] === "oneOf") return { kind: "choice", conditions: [], members: node[2] };
    const base = node[2];
    const under = Array.isArray(base) && base[0] === "record"
      ? group(base[1] as [string, SignatureType][], groups, inList) : shape(base as SignatureType, groups, inList, hops + 1);
    return { ...under, conditions: [node[3], ...under.conditions] };
  }
  return shape;
}

class Unshown extends Error {}

const calendar = (value: string) => {
  const parts = /^(\d{4,6})-(\d\d)-(\d\d)$/.exec(value);
  if (!parts) return false;
  const [year, month, day] = parts.slice(1).map(Number);
  const date = new Date(0);
  date.setUTCFullYear(year, month - 1, day);
  return year > 0 && date.getUTCMonth() === month - 1 && date.getUTCDate() === day;
};

const label = (path: Path) => path.map((step, i) =>
  typeof step === "number" ? "[" + step + "]" : (i ? "." : "") + step).join("");

/** What the form shows for this text, or why it can't without losing something. */
export function form(text: string, signature: Signature, goal: string, tally?: { fields: number }): Form {
  const found = signature.goals.find(item => item[0] === goal);
  if (!found) return { reason: "The program has no goal `" + goal + "`." };
  if (new TextEncoder().encode(text).length > sizeLimit) return { reason: "The input is too big." };
  let root: Json;
  try {
    const parsed = read(text.trim() ? text : "{}");
    if (parsed.repeated !== undefined) return { reason: "`" + parsed.repeated + "` appears twice in one object." };
    root = parsed.root;
  } catch {
    return { reason: "The input isn't valid JSON, or is nested too deeply." };
  }
  if (root.t !== "o") return { reason: "The input isn't a JSON object." };
  const doc = text.trim() ? text : "{}";
  const shape = shapes(signature);
  const wrong = (path: Path, kind: string): never => {
    throw new Unshown("`" + label(path) + "` isn't " + kind + ".");
  };

  // Every value is checked before any control is built, so a row past the limit can't hide one the form would lose.
  function known(node: Json | undefined, fields: [string, Shape][], path: Path) {
    if (node?.t !== "o") return;
    const types = new Map(fields);
    for (const { key } of node.m) {
      if (!types.has(key)) throw new Unshown("`" + label([...path, key]) + "` isn't a " +
        (path.length ? "field of its record." : "parameter of `" + goal + "`."));
    }
    for (const { key, value } of node.m) fits(value, types.get(key)!, [...path, key]);
  }

  function fits(node: Json, type: Shape, path: Path) {
    if (node.t === "0" && type.optional) return;
    switch (type.kind) {
      case "number": if (node.t !== "n" && node.t !== "s") wrong(path, "a Number"); break;
      case "text": if (node.t !== "s") wrong(path, "a Text"); break;
      case "date": if (node.t !== "s" || node.v !== "" && !calendar(node.v)) wrong(path, "a Date"); break;
      case "boolean": if (node.t !== "b") wrong(path, "a Boolean"); break;
      case "choice": if (node.t !== "s" || !type.members!.includes(node.v)) wrong(path, "one of its choices"); break;
      case "record":
        if (node.t !== "o") wrong(path, "a record");
        known(node, type.fields!, path);
        break;
      case "list":
        if (node.t !== "a") wrong(path, "a list");
        else node.i.forEach((entry, i) => {
          if (type.item!.kind === "record" && entry.t !== "o") wrong([...path, i], "a record");
          if (entry.t === "0" && !type.item!.optional) wrong([...path, i], "a value of the list");
          fits(entry, type.item!, [...path, i]);
        });
    }
  }

  function members(node: Json | undefined, fields: [string, Shape][], path: Path): Field[] {
    const values = new Map(node?.t === "o" ? node.m.map(member => [member.key, member.value]) : []);
    return fields.map(([name, type]) => field(values.get(name), type, [...path, name], name));
  }

  function field(node: Json | undefined, type: Shape, path: Path, name: string): Field {
    if (tally) tally.fields++;
    const out: Field = { path, id: "f-" + path.join("-"), name, kind: type.kind, optional: !!type.optional,
      conditions: type.conditions, state: !node ? "unset" : node.t === "0" && type.optional ? "null" : "value",
      value: "", members: type.members ?? [], children: [], hidden: 0 };
    const value = out.state === "value" ? node : undefined;
    const raw = value && doc.slice(value.start, value.end);
    switch (type.kind) {
      case "json": {
        // A text that is not JSON was typed here, and shows as typed. A text no field line can hold shows as its token.
        let typed: string | undefined;
        if (value?.t === "s") {
          try { read(value.v); } catch { typed = value.v; }
        }
        out.value = typed ?? raw ?? "";
        break;
      }
      case "number":
        if (value?.t === "n") out.value = raw!;
        else if (value?.t !== "s") break;
        else if (/[\r\n]/.test(value.v)) Object.assign(out, { kind: "json", stands: "number", value: raw });
        else out.value = value.v;
        break;
      case "text":
        if (value?.t !== "s") break;
        // A text field turns a carriage return into something else, so this value keeps its JSON.
        if (value.v.includes("\r")) Object.assign(out, { kind: "json", stands: "text", value: raw });
        else out.value = value.v;
        break;
      case "date":
        if (value?.t === "s") out.value = value.v;
        break;
      case "boolean":
        out.value = raw ?? (out.state === "null" ? "null" : "");
        break;
      case "choice":
        out.value = value?.t === "s" ? "m" + out.members.indexOf(value.v) : out.state === "null" ? "null" : "";
        break;
      case "record":
        out.blank = blank(type);
        out.children = members(value, type.fields!, path);
        break;
      case "list": {
        const items = value?.t === "a" ? value.i : [];
        const item = type.item!;
        out.children = items.slice(0, rowLimit).map((entry, i) => field(entry, item, [...path, i], String(i)));
        out.hidden = items.length - out.children.length;
        out.conditions = [...type.conditions, ...item.conditions];
        out.item = item.kind;
        out.itemOptional = !!item.optional;
        out.itemMembers = item.members ?? [];
        if (item.kind === "record") {
          out.itemBlank = blank(item);
          out.columns = item.fields!.map(([name, cell]) => ({ name, conditions: cell.conditions }));
        }
      }
    }
    return out;
  }

  try {
    const params = found[1].map(([name, type]): [string, Shape] => [name, shape(type, 0, false)]);
    known(root, params, []);
    return { fields: members(root, params, []) };
  } catch (error) {
    if (error instanceof Unshown) return { reason: error.message };
    throw error;
  }
}

/** Reads again only when the input, the signature or the goal is another one. */
export function reader(read: typeof form = form) {
  let last: { text: string; signature: Signature; goal: string; made: Form } | undefined;
  return (text: string, signature: Signature, goal: string): Form => {
    if (last?.text !== text || last.signature !== signature || last.goal !== goal) {
      last = { text, signature, goal, made: read(text, signature, goal) };
    }
    return last.made;
  };
}

/** Each refusal, by the id of the deepest field its input path reaches (R-CLI-07). */
export function refusals(fields: Field[], problems: Problem[]) {
  const out: Record<string, string[]> = {};
  for (const { code, message, input } of problems) {
    let list = fields;
    let found: Field | undefined;
    for (const step of input ?? []) {
      const next = list.find(field => field.path.at(-1) === step);
      if (!next) break;
      found = next;
      list = next.children;
    }
    if (found) (out[found.id] ??= []).push(code + " " + message);
  }
  return out;
}

/** Comma-separated values with quotes, CRLF or LF, and a leading byte-order mark. A cell knows whether it was quoted. */
export function csv(text: string): { value: string; quoted: boolean }[][] {
  const rows: { value: string; quoted: boolean }[][] = [];
  const plain = /[^",\r\n]*/y;
  let at = text.startsWith("\ufeff") ? 1 : 0;
  let row: { value: string; quoted: boolean }[] = [];
  while (at < text.length || row.length) {
    const fail = () => Error("The CSV has a quote out of place in row " + (rows.length + 1) + ".");
    const quoted = text[at] === '"';
    let value: string;
    if (quoted) {
      // Scanned for the reason `read` scans a string.
      let end = text.indexOf('"', at + 1);
      while (end >= 0 && text[end + 1] === '"') end = text.indexOf('"', end + 2);
      if (end < 0) throw fail();
      value = text.slice(at + 1, end).replaceAll('""', '"');
      at = end + 1;
    } else {
      plain.lastIndex = at;
      value = plain.exec(text)![0];
      at += value.length;
    }
    row.push({ value, quoted });
    const comma = text[at] === ",";
    const line = text.startsWith("\r\n", at) ? 2 : text[at] === "\n" ? 1 : 0;
    if (!comma && !line && at < text.length) throw fail();
    at += comma ? 1 : line;
    if (!comma) {
      rows.push(row);
      row = [];
    }
  }
  return rows;
}

/** The table's new JSON from CSV whose header names its fields, or an error that changes nothing. */
export function table(field: Field, signature: Signature, goal: string, text: string): string {
  const [header, ...rows] = csv(text);
  if (!header) throw Error("The CSV is empty.");
  const columns = field.columns!;
  const names = header.map(cell => cell.value);
  const known = new Set(columns.map(column => column.name));
  const seen = new Set<string>();
  for (const name of names) {
    if (!known.has(name)) throw Error("Unknown column `" + name + "`.");
    if (seen.has(name)) throw Error("Column `" + name + "` appears twice.");
    seen.add(name);
  }
  for (const { name } of columns) if (!seen.has(name)) throw Error("Missing column `" + name + "`.");
  // One row of the table with nothing set names each cell's control.
  const probe = form(put("{}", field.path, "[{}]"), signature, goal);
  let list = probe.fields!;
  for (const step of field.path) list = list.find(item => item.path.at(-1) === step)!.children;
  const cells = new Map(list[0].children.map(cell => [cell.name, cell]));
  return "[" + rows.map((row, index) => {
    if (row.length !== names.length) {
      throw Error("Row " + (index + 1) + " has " + row.length + " values where the header has " + names.length + ".");
    }
    const values = new Map(row.map((cell, i) => [names[i], cell]));
    return "{" + columns.flatMap(({ name }) => {
      const { value, quoted } = values.get(name)!;
      const type = cells.get(name)!;
      const refused = () => Error("Row " + (index + 1) + " has a value column `" + name + "` can't take.");
      let out: string | undefined;
      if (value === "" && !quoted && type.optional) out = "null";
      else if (value === "" && type.kind !== "text") out = undefined;
      else if (type.kind === "boolean") {
        const word = value.toLowerCase();
        if (!["true", "false", "yes", "no"].includes(word)) throw refused();
        out = String(word === "true" || word === "yes");
      } else if (type.kind === "choice") {
        if (!type.members.includes(value)) throw refused();
        out = JSON.stringify(value);
      } else if (type.kind === "date") {
        if (!calendar(value)) throw refused();
        out = JSON.stringify(value);
      } else out = token(type, value);
      return out === undefined ? [] : [JSON.stringify(name) + ": " + out];
    }).join(", ") + "}";
  }).join(", ") + "]";
}

/** A file's text, refused when it is over the run input's cap or isn't UTF-8. */
export async function fileText(file: Blob) {
  if (file.size > sizeLimit) throw Error("The file is too big.");
  try { return new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer()); }
  catch { throw Error("The file isn't UTF-8 text."); }
}

export function today(now = new Date()) {
  const two = (n: number) => String(n).padStart(2, "0");
  return String(now.getFullYear()).padStart(4, "0") + "-" + two(now.getMonth() + 1) + "-" + two(now.getDate());
}
