const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
export const cap = 4 * 1024 * 1024;
const digestPattern = /^[a-f0-9]{64}$/;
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
    const bound = path === card.source ? 262144 : path === card.lock ? cap : 17 * 65536;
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

export function frame(project: Project, build: string, trace = true) {
  const { source, lock, input, artifacts, goal, id } = project;
  const header = { protocol: "velme-web/1", build, path: id, lock_path: project.lockPath, goal,
    artifacts: artifacts.map(([key]) => key), files: 0, trace, preview: false,
    fetch: [], send: [], read: [], write: [], fixtures: [] };
  const parts = [JSON.stringify(header), source, lock, "", input, ...artifacts.map(([, text]) => text)]
    .map(text => encoder.encode(text));
  const length = parts.reduce((total, bytes) => total + bytes.length + 4, 0);
  requireValid(parts[2].length <= 16 * 1024 * 1024 && parts[4].length <= 16 * 1024 * 1024 &&
    parts[0].length <= 65536 && parts[1].length <= 262144 &&
    parts.slice(5).every(bytes => bytes.length <= 17 * 65536) && length <= 32 * 1024 * 1024);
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

// Only source and lock are editable project data. Resolve immutable artifacts from the pinned gallery.
export function payload(project: Project, release: string) {
  return encoder.encode(JSON.stringify({ release, id: project.id, source: project.source, lock: project.lock }));
}

export function readProject(bytes: Uint8Array) {
  requireValid(bytes.length <= cap);
  const { release, id, source, lock } = JSON.parse(decoder.decode(bytes));
  requireValid(typeof release === "string" && digestPattern.test(release) && typeof id === "string" &&
    typeof source === "string" && typeof lock === "string");
  return { release, id, source, lock };
}

export async function fragment(data: Uint8Array<ArrayBuffer>) {
  const stream = new Blob([data]).stream().pipeThrough(new CompressionStream("deflate-raw"));
  const bytes = new Uint8Array(await new Response(stream).arrayBuffer());
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return "#project=" + btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

export async function inflate(value: string) {
  requireValid(value.length <= cap * 2 && /^[\w-]+$/.test(value));
  const bytes = Uint8Array.from(atob(value.replaceAll("-", "+").replaceAll("_", "/")), c => c.charCodeAt(0));
  const reader = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("deflate-raw")).getReader();
  const out = new Uint8Array(cap);
  let used = 0;
  try {
    for (let i = 0; i <= cap; ++i) {
      const { value, done } = await reader.read();
      if (done) return out.subarray(0, used);
      requireValid(value.length && used + value.length <= cap);
      out.set(value, used);
      used += value.length;
    }
    throw Error("Project too large");
  } finally {
    await reader.cancel();
  }
}

// A single stored entry. Re-encoding checks both directories, CRC and lengths without extracting paths.
const filename = encoder.encode("project.json");
export function zip(bytes: Uint8Array) {
  requireValid(bytes.length <= cap);
  let crc = -1;
  for (const byte of bytes) {
    crc ^= byte;
    for (let i = 0; i < 8; ++i) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
  }
  const offset = 30 + filename.length + bytes.length;
  const size = 46 + filename.length;
  const data = new Uint8Array(offset + size + 22);
  const view = new DataView(data.buffer);
  let pos = 0;
  function short(n: number) { view.setUint16(pos, n, true); pos += 2; }
  function long(n: number) { view.setUint32(pos, n, true); pos += 4; }
  function entry() {
    [20, 0, 0, 0, 33].forEach(short);
    [~crc, bytes.length, bytes.length].forEach(long);
    short(filename.length);
    short(0);
  }
  long(0x04034b50);
  entry();
  data.set(filename, pos);
  data.set(bytes, pos + filename.length);
  pos = offset;
  long(0x02014b50);
  short(20);
  entry();
  pos = offset + 46;
  data.set(filename, pos);
  pos += filename.length;
  long(0x06054b50);
  [0, 0, 1, 1].forEach(short);
  long(size);
  long(offset);
  short(0);
  return data;
}

export function unzip(data: Uint8Array) {
  const bytes = data.subarray(30 + filename.length, data.length - 46 - filename.length - 22);
  const expected = zip(bytes);
  requireValid(data.length === expected.length && data.every((byte, i) => byte === expected[i]));
  return bytes;
}
