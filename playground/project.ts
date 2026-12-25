import type { Report } from "./state";

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
export const cap = 4 * 1024 * 1024;
// Legacy project.json has two headers, two copies of its name and an end record.
export const archiveCap = cap + 30 + 46 + 2 * "project.json".length + 22;
export const inputError = "The input is too big.";
export const nameError = "ZIP entry names must be UTF-8";
export const oversized = (input: string) => encoder.encode(input).length > 16 * 1024 * 1024;
const digestPattern = /^[a-f0-9]{64}$/;
const artifactCap = 17 * 65536;
export type Card = {
  lesson: string; panels: string[];
  source: string; lock: string; goal: string; input: string; sha256: Record<string, string>;
};
export type Project = {
  id: string; lockPath?: string; source: string; lock: string; artifacts: [string, string][]; goal: string; input: string;
};

function requireValid(valid: unknown): asserts valid {
  if (!valid) throw Error("Invalid project or project limit exceeded");
}

// Keep non-round-tripping JSON decimals as raw tokens, including nested trace values.
const json = JSON as JSON & { rawJSON(token: string): unknown };
export function parseExact(text: string) {
  return JSON.parse(text, (_key, value, context?: { source: string }) => {
    if (typeof value !== "number") return value;
    requireValid(context?.source);
    return String(value) === context!.source ? value : json.rawJSON(context!.source);
  });
}

// Slice input values from the verified JSON before passing them to the host.
// Object conversion loses duplicate keys and numeric precision. Only match
// direct card fields, skipping quoted delimiters and nested input values.
function inputs(text: string) {
  const values: string[] = [];
  let depth = 0, start = -1;
  for (const match of text.matchAll(/"(?:[^"\\]|\\.)*"\s*:?|[{}\[\],]/g)) {
    const token = match[0];
    if (depth === 3 && start >= 0 && (token === "," || token === "}")) {
      values.push(text.slice(start, match.index).trim());
      start = -1;
    }
    if (token === "{" || token === "[") depth++;
    else if (token === "}" || token === "]") depth--;
    else if (depth === 3 && token.endsWith(":") && JSON.parse(token.slice(0, -1)) === "input") {
      start = match.index! + token.length;
    }
  }
  return values;
}

export function gallery(manifest: { gallery: Card[]; sha256: Record<string, string> }, text: string) {
  const cards = manifest.gallery;
  requireValid(Array.isArray(cards) && cards.length > 0 && cards.length <= 20);
  const raw = inputs(text);
  requireValid(raw.length === cards.length);
  const seen = new Set<string>();
  for (const card of cards) {
    requireValid(typeof card.source === "string" && card.source.startsWith("examples/"));
    const base = card.source.slice(0, card.source.lastIndexOf("/") + 1);
    requireValid(!seen.has(card.source) && card.lock === base + "velme.lock" &&
      typeof card.goal === "string" && card.input !== undefined);
    requireValid(typeof card.lesson === "string" && card.lesson.trim() && !/[\r\n]/.test(card.lesson));
    requireValid(Array.isArray(card.panels) && card.panels.length > 0 &&
      new Set(card.panels).size === card.panels.length &&
      card.panels.every(panel => ["Check", "Run", "Trace", "Lock", "Preview"].includes(panel)));
    seen.add(card.source);
    requireValid(card.sha256?.[card.source] && card.sha256[card.lock]);
    for (const [path, hash] of Object.entries(card.sha256)) {
      requireValid(path.split("/").length <= 32 && encoder.encode(path).length <= 1024);
      requireValid(path === card.source || path === card.lock ||
        (path.startsWith(base) && /^\.velme\/artifacts\/b3-[a-f0-9]{64}\.json$/.test(path.slice(base.length))));
      requireValid(typeof hash === "string" && digestPattern.test(hash) &&
        manifest.sha256[`assets/gallery-${hash}.txt`] === hash);
    }
  }
  return cards.map((card, index) => ({ ...card, input: raw[index] }));
}

export async function activate(card: Card, asset: (path: string, cap: number) => Promise<ArrayBuffer>,
                               sha256: (bytes: ArrayBuffer) => Promise<string>) {
  const project: Project = { id: card.source, lockPath: card.lock, goal: card.goal, input: card.input,
    source: "", lock: "", artifacts: [] };
  let remaining = cap;
  for (const [path, hash] of Object.entries(card.sha256)) {
    const bound = path === card.source ? 262144 : path === card.lock ? cap : artifactCap;
    const bytes = await asset(`assets/gallery-${hash}.txt`, Math.min(bound, remaining));
    requireValid(await sha256(bytes) === hash);
    remaining -= bytes.byteLength;
    const text = decoder.decode(bytes);
    if (path === card.source) project.source = text;
    else if (path === card.lock) project.lock = text;
    else project.artifacts.push(["b3:" + path.slice(-69, -5), text]);
  }
  return project;
}

/** `questions` asks for that many questions about the locked project instead of a run (R-WEB-21). */
export function frame(project: Project, build: string, questions?: number) {
  const { source, lock, input, artifacts, goal, id } = project;
  const header = { protocol: "velme-web/1", build, path: id, lock_path: project.lockPath, goal,
    artifacts: artifacts.map(([key]) => key), files: 0, trace: questions === undefined, preview: false, questions,
    fetch: [], send: [], read: [], write: [], fixtures: [] };
  const parts = [JSON.stringify(header), source, lock, "", input, ...artifacts.map(([, text]) => text)]
    .map(text => encoder.encode(text));
  const length = parts.reduce((total, bytes) => total + bytes.length + 4, 0);
  requireValid(parts[2].length <= 16 * 1024 * 1024 && parts[4].length <= 16 * 1024 * 1024 &&
    parts[0].length <= 65536 && parts[1].length <= 262144 &&
    parts.slice(5).every(bytes => bytes.length <= artifactCap) && length <= 32 * 1024 * 1024);
  const data = new Uint8Array(length);
  const view = new DataView(data.buffer);
  let offset = 0;
  for (const bytes of parts) {
    view.setUint32(offset, bytes.length, true);
    data.set(bytes, offset + 4);
    offset += 4 + bytes.length;
  }
  return data;
}

type Shared = Pick<Project, "id" | "source" | "lock"> & {
  release: string; input?: string; artifacts?: Project["artifacts"]; goal?: string;
};

// A link holds each artifact whose key is in the lock text, so the project runs where it is opened (R-WEB-14).
export function payload({ id, source, lock, input, goal, artifacts: held }: Project, release: string) {
  const artifacts = [...new Map(held)].filter(([key]) => lock.includes(key)).sort(([a], [b]) => a < b ? -1 : 1);
  return encoder.encode(JSON.stringify({ release, id, source, lock, input, goal, artifacts }));
}

function validArtifacts(list: unknown) {
  return Array.isArray(list) && new Set(list.map(entry => entry?.[0])).size === list.length && list.every(entry =>
    Array.isArray(entry) && entry.length === 2 && typeof entry[0] === "string" && /^b3:[a-f0-9]{64}$/.test(entry[0]) &&
    typeof entry[1] === "string" && encoder.encode(entry[1]).length <= artifactCap);
}

// An older link and the legacy project.json have neither goal nor artifacts. An app link needs both.
export function readProject(bytes: Uint8Array, app = false): Shared {
  requireValid(bytes.length <= cap);
  const { release, id, source, lock, input, artifacts, goal } = JSON.parse(decoder.decode(bytes));
  requireValid(typeof release === "string" && digestPattern.test(release) && sourcePath(id) &&
    typeof source === "string" && typeof lock === "string" && (input === undefined || typeof input === "string") &&
    (goal === undefined ? !app : typeof goal === "string") && (artifacts === undefined ? !app : validArtifacts(artifacts)));
  return { release, id, source, lock, input, goal, artifacts };
}

/** The project of a link or import that the gallery doesn't have. Its lock is beside its source. */
export function own({ id, source, lock, input = "{}", goal = "Main", artifacts = [] }: Shared): Project {
  const end = id.lastIndexOf("/") + 1;
  return { id, lockPath: end ? id.slice(0, end) + "velme.lock" : undefined, source, lock, input, goal, artifacts };
}

/** Why the project's goal gets no app, or nothing when it may (R-WEB-18). `report` is the check of its current source and
 * lock. */
export function appBlock(goal: string, report?: Report) {
  if (!report) return "unchecked";
  if (report.status !== "ok") return "problems";
  if (!report.signature || !report.locked) return "big";
  const found = report.signature.goals.find(([name]) => name === goal);
  return !found ? "goal" : !found[3] ? "effects" : report.locked.includes(goal) ? "" : "build";
}

/** Why the project gets no app link, or nothing. */
export function appRefusal(goal: string, report?: Report) {
  const why = appBlock(goal, report);
  return why && {
    unchecked: "Check this project first.", problems: "The check found problems.", big: "This project is too big.",
    goal: "This program doesn't have the run goal.", effects: `${goal}, or a goal it calls, has effects.`, build: `Build ${goal} first.`,
  }[why];
}

function base64url(bytes: Uint8Array) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

export async function fragment(data: Uint8Array<ArrayBuffer>, app = false) {
  const stream = new Blob([data]).stream().pipeThrough(new CompressionStream("deflate-raw"));
  const bytes = new Uint8Array(await new Response(stream).arrayBuffer());
  if (!app) return "#project=" + base64url(bytes);
  const checked = new Uint8Array(bytes.length + 4);
  checked.set(bytes);
  new DataView(checked.buffer).setUint32(bytes.length, checksum(bytes), true);
  return "#app=" + base64url(checked);
}

export async function inflate(value: string, app = false) {
  requireValid(value.length <= cap * 2 && /^[\w-]+$/.test(value));
  const bytes = Uint8Array.from(atob(value.replaceAll("-", "+").replaceAll("_", "/")), c => c.charCodeAt(0));
  if (!app) return decompress(bytes, cap);
  // R-WEB-18: any one changed character differs here, before inflating. The last one can also hold unused bits.
  const end = bytes.length - 4;
  requireValid(end > 0 && base64url(bytes) === value &&
    new DataView(bytes.buffer).getUint32(end, true) === checksum(bytes.subarray(0, end)));
  return decompress(bytes.subarray(0, end), cap);
}

async function decompress(bytes: Uint8Array<ArrayBuffer>, limit: number) {
  const reader = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("deflate-raw")).getReader();
  const out = new Uint8Array(limit);
  let used = 0;
  try {
    for (let i = 0; i <= limit; ++i) {
      const { value, done } = await reader.read();
      if (done) return out.subarray(0, used);
      requireValid(value.length && used + value.length <= limit);
      out.set(value, used);
      used += value.length;
    }
    throw Error("Project too large");
  } finally {
    await reader.cancel();
  }
}

function stem(id: string) {
  const name = id.split("/").at(-1)!;
  requireValid(name.endsWith(".velme") && safePath(name.slice(0, -6)));
  return name.slice(0, -6);
}

export function zip(project: Project, release: string) {
  const { id, source, input, lock, goal, artifacts } = project;
  if (oversized(input)) throw Error(inputError);
  const root = stem(id);
  const files = new Map([
    [root + ".velme", source], ["velme.lock", lock], ["input.json", input.trim() ? input : "{}"],
    ["playground.json", JSON.stringify({ release, id, goal })],
  ]);
  for (const [key, bytes] of artifacts) {
    requireValid(/^b3:[a-f0-9]{64}$/.test(key));
    files.set(".velme/artifacts/b3-" + key.slice(3) + ".json", bytes);
  }
  requireValid(files.size === 4 + artifacts.length);
  return stored(Array.from(files, ([name, text]) => [root + "/" + name, encoder.encode(text)]));
}

function checksum(bytes: Uint8Array) {
  let crc = -1;
  for (const byte of bytes) {
    crc ^= byte;
    for (let i = 0; i < 8; ++i) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
  }
  return ~crc >>> 0;
}

const maxEntries = 1024;
export function stored(files: [string, Uint8Array][]) {
  requireValid(files.length <= maxEntries);
  let offset = 0, size = 0;
  const entries = files.map(([name, bytes]) => {
    const filename = encoder.encode(name);
    requireValid(filename.length <= 65535);
    const start = offset;
    offset += 30 + filename.length + bytes.length;
    size += 46 + filename.length;
    return { filename, bytes, start, crc: checksum(bytes) };
  });
  requireValid(offset + size + 22 <= cap);
  const data = new Uint8Array(offset + size + 22);
  const view = new DataView(data.buffer);
  let pos = 0;
  function short(n: number) { view.setUint16(pos, n, true); pos += 2; }
  function long(n: number) { view.setUint32(pos, n, true); pos += 4; }
  for (const central of [false, true]) {
    for (const { filename, bytes, start, crc } of entries) {
      long(central ? 0x02014b50 : 0x04034b50);
      if (central) short(20);
      [20, 0, 0, 0, 33].forEach(short);
      [crc, bytes.length, bytes.length].forEach(long);
      short(filename.length);
      short(0);
      if (central) { pos += 10; long(start); }
      data.set(filename, pos);
      pos += filename.length;
      if (!central) { data.set(bytes, pos); pos += bytes.length; }
    }
  }
  long(0x06054b50);
  [0, 0, files.length, files.length].forEach(short);
  long(size);
  long(offset);
  short(0);
  return data;
}

function sourcePath(id: unknown): id is string {
  return typeof id === "string" && safePath(id) && !!stem(id);
}

function safePath(path: string) {
  return !/[\\:\0]/.test(path) && path.split("/").every(part => part && part !== "." && part !== "..");
}

// D-332. Walk the central directory, checking each local record before inflating it.
export async function unzip(data: Uint8Array<ArrayBuffer>) {
  requireValid(data.length <= archiveCap);
  function entryName(bytes: Uint8Array) {
    try { return decoder.decode(bytes); }
    catch { throw Error(nameError); }
  }
  const view = new DataView(data.buffer, data.byteOffset, data.length);
  const u16 = (at: number) => view.getUint16(at, true);
  const u32 = (at: number) => view.getUint32(at, true);
  function extras(at: number, length: number) {
    const end = at + length;
    while (at < end) {
      requireValid(at + 4 <= end && u16(at) !== 1);
      at += 4 + u16(at + 2);
    }
    requireValid(at === end);
  }
  let end = data.length - 22;
  while (end >= 0 && data.length - end <= 65557 &&
    (u32(end) !== 0x06054b50 || end + 22 + u16(end + 20) !== data.length)) --end;
  const count = u16(end + 10), directory = u32(end + 16);
  requireValid(end >= 0 && data.length - end <= 65557 && !u32(end + 4) && count === u16(end + 8) &&
    count <= maxEntries && directory + u32(end + 12) === end);
  const files = new Map<string, Uint8Array>();
  const names = new Set<string>();
  const ranges: [number, number][] = [];
  let pos = directory, total = 0, root = "";
  for (let i = 0; i < count; ++i) {
    const flags = u16(pos + 8), method = u16(pos + 10), crc = u32(pos + 16);
    const packed = u32(pos + 20), size = u32(pos + 24), length = u16(pos + 28), local = u32(pos + 42);
    total += size;
    requireValid(u32(pos) === 0x02014b50 && !u16(pos + 34) && !(flags & ~0x80e) &&
      (method === 0 || method === 8) && total <= cap && u32(local) === 0x04034b50 &&
      u16(local + 6) === flags && u16(local + 8) === method && u16(local + 26) === length);
    const path = entryName(data.subarray(pos + 46, pos + 46 + length));
    const dir = path.endsWith("/");
    const name = dir ? path.slice(0, -1) : path;
    requireValid(safePath(name) && !names.has(name) &&
      entryName(data.subarray(local + 30, local + 30 + length)) === path);
    names.add(name);
    extras(pos + 46 + length, u16(pos + 30));
    extras(local + 30 + length, u16(local + 28));
    const start = local + 30 + length + u16(local + 28);
    let stop = start + packed;
    const values = [crc, packed, size];
    requireValid(values.every((n, j) => {
      const field = u32(local + 14 + j * 4);
      return field === n || ((flags & 8) && field === 0);
    }));
    if (flags & 8) {
      if (u32(stop) === 0x08074b50 && !values.every((n, j) => u32(stop + j * 4) === n)) stop += 4;
      requireValid(values.every((n, j) => u32(stop + j * 4) === n));
      stop += 12;
    }
    requireValid(stop <= directory && ranges.every(([a, b]) => stop <= a || local >= b));
    ranges.push([local, stop]);
    pos += 46 + length + u16(pos + 30) + u16(pos + 32);
    const raw = data.subarray(start, start + packed);
    const bytes = method ? await decompress(raw, size) : raw;
    requireValid(bytes.length === size && checksum(bytes) === crc && (!dir || !size));
    if (!dir && name === ".DS_Store") continue;
    if (name === "__MACOSX" && dir) continue;
    if (path.startsWith("__MACOSX/")) {
      const [, mirror, ...parts] = name.split("/");
      root ||= mirror;
      requireValid(mirror === root && (dir || /^\._.+/.test(parts.at(-1) ?? "")));
      continue;
    }
    root ||= name.split("/")[0];
    requireValid(name.split("/")[0] === root);
    if (!dir && name.endsWith("/.DS_Store")) continue;
    if (dir) requireValid([root, root + "/.velme", root + "/.velme/artifacts"].includes(name));
    else files.set(path, bytes);
  }
  requireValid(pos === end);
  if (files.size === 1 && files.has("project.json")) return readProject(files.get("project.json")!);
  requireValid(data.length <= cap);
  function take(name: string) {
    const path = root + "/" + name;
    const bytes = files.get(path);
    requireValid(bytes && files.delete(path));
    return decoder.decode(bytes);
  }
  const { release, id, goal } = JSON.parse(take("playground.json"));
  requireValid(typeof release === "string" && digestPattern.test(release) && sourcePath(id) &&
    (goal === undefined || typeof goal === "string"));
  const source = take(stem(id) + ".velme"), lock = take("velme.lock"), input = take("input.json");
  const artifacts: Project["artifacts"] = [];
  for (const [path, bytes] of files) {
    const match = /^\.velme\/artifacts\/b3-([a-f0-9]{64})\.json$/.exec(path.slice(root.length + 1));
    requireValid(path.startsWith(root + "/") && match && bytes.length <= artifactCap);
    artifacts.push(["b3:" + match![1], decoder.decode(bytes)]);
  }
  return { release, id, source, lock, input, goal, artifacts };
}
