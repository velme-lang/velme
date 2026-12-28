// Page-owned provider controller, key store, manifest admission and velme-web/1 port (R-SEC-22).
// Credentials stay strictly in page memory and enter only the single admitted HTTP header on Fetch.

export type Codec = "messages" | "responses";
export type CredentialPolicy = "api_key" | "bearer";

export type TupleEntry = {
  readonly id: string;
  readonly provider: string;
  readonly url: string;
  readonly model: string;
  readonly codec: Codec;
  readonly headers: readonly (readonly [string, string])[];
  readonly credential: CredentialPolicy;
  readonly prerequisites: string;
};

export type BuildLimits = {
  output_tokens: number;
  reply_bytes: number;
  request_bytes: number;
  attempts: number;
  attempt_ms: number;
  build_ms: number;
  max_calls_per_build: number;
};

export type DisclosureView = {
  build: readonly [string, string];
  revision: string;
  key_generation: string;
  tuple: string;
  target: {
    provider: string;
    url: string;
    model: string;
    codec: Codec;
    headers: readonly (readonly [string, string])[];
  };
  data: string;
  charge_notice: string;
  max_calls_per_build: number;
  attempts: number;
  build_ms: number;
  attempt_ms: number;
  request_bytes: number;
  reply_bytes: number;
  output_tokens: number;
};

export type SafeSummary = {
  readonly code: string;
  readonly attempts: number;
  readonly elapsed_ms: number;
};

// Marked pure so the shell measurement, which never uses it, leaves it out (D-369).
export const DEFAULT_BUILD_LIMITS: Readonly<BuildLimits> = /* @__PURE__ */ Object.freeze({
  output_tokens: 4096,
  reply_bytes: 1024 * 1024,
  request_bytes: 256 * 1024,
  attempts: 6,
  attempt_ms: 20_000,
  build_ms: 90_000,
  max_calls_per_build: 50,
});

const U64_MAX = 18446744073709551615n;
const MAX_META_BYTES = 4096;
const MAX_META_DEPTH = 8;
const MAX_KEY_BYTES = 4096;
const MAX_REPLY_BYTES = 1024 * 1024;
const MAX_REQUEST_BYTES = 256 * 1024;
const MAX_OUTPUT_TOKENS = 4096;
const MAX_ATTEMPTS = 6;
const MAX_BUILD_MS = 90_000;
const MAX_ATTEMPT_MS = 20_000;
const MAX_RETRY_AFTER_MS = 30_000;
const SUMMARY_CAP = 32;
const DIGEST_RE = /^[0-9a-f]{64}$/;
const encoder = new TextEncoder();
const fatalDecoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const lossyDecoder = new TextDecoder("utf-8", { fatal: false });

const ANTHROPIC_HEADERS: readonly (readonly [string, string])[] = Object.freeze([
  Object.freeze(["anthropic-version", "2023-06-01"] as const),
  Object.freeze(["anthropic-dangerous-direct-browser-access", "true"] as const),
  Object.freeze(["content-type", "application/json"] as const),
]);
const OPENAI_HEADERS: readonly (readonly [string, string])[] = Object.freeze([
  Object.freeze(["content-type", "application/json"] as const),
]);

// Closed per-release manifest table (R-SEC-22). Never split a tuple id to derive fields.
const CLOSED_TUPLES: ReadonlyMap<string, Omit<TupleEntry, "prerequisites">> = new Map<
  string,
  Omit<TupleEntry, "prerequisites">
>([
  ["anthropic-messages-haiku-5-5", Object.freeze({
    id: "anthropic-messages-haiku-5-5",
    provider: "anthropic",
    url: "https://api.anthropic.com/v1/messages",
    model: "claude-haiku-5-5",
    codec: "messages" as const,
    headers: ANTHROPIC_HEADERS,
    credential: "api_key" as const,
  })],
  ["anthropic-messages-sonnet-5-5", Object.freeze({
    id: "anthropic-messages-sonnet-5-5",
    provider: "anthropic",
    url: "https://api.anthropic.com/v1/messages",
    model: "claude-sonnet-5-5",
    codec: "messages" as const,
    headers: ANTHROPIC_HEADERS,
    credential: "api_key" as const,
  })],
  ["openai-responses-gpt-6.3-astra", Object.freeze({
    id: "openai-responses-gpt-6.3-astra",
    provider: "openai",
    url: "https://api.openai.com/v1/responses",
    model: "gpt-6.3-astra",
    codec: "responses" as const,
    headers: OPENAI_HEADERS,
    credential: "bearer" as const,
  })],
  ["openai-responses-gpt-6.1-sol", Object.freeze({
    id: "openai-responses-gpt-6.1-sol",
    provider: "openai",
    url: "https://api.openai.com/v1/responses",
    model: "gpt-6.1-sol",
    codec: "responses" as const,
    headers: OPENAI_HEADERS,
    credential: "bearer" as const,
  })],
]);

export function parseDecimalU64(value: unknown): bigint | undefined {
  if (typeof value !== "string" || !/^(0|[1-9]\d{0,19})$/.test(value)) return undefined;
  const n = BigInt(value);
  return n <= U64_MAX ? n : undefined;
}

export function isValidKey(value: unknown): value is string {
  return typeof value === "string" && value.length >= 1 && value.length <= MAX_KEY_BYTES && /^[\x21-\x7e]+$/.test(value);
}

function sameHeaders(actual: unknown, expected: readonly (readonly [string, string])[]): boolean {
  if (!Array.isArray(actual) || actual.length !== expected.length) return false;
  for (let i = 0; i < expected.length; i++) {
    const pair = actual[i];
    if (!Array.isArray(pair) || pair.length !== 2 || pair[0] !== expected[i][0] || pair[1] !== expected[i][1]) {
      return false;
    }
    const lower = pair[0].toLowerCase();
    if (lower === "x-api-key" || lower === "authorization" || lower === "cookie") return false;
  }
  return true;
}

export function enabledTuplesFromManifest(manifest: Record<string, unknown> | undefined): readonly TupleEntry[] {
  const providers = manifest?.providers as { tuples?: unknown } | undefined;
  if (!providers || !Array.isArray(providers.tuples)) return Object.freeze([]);
  const seen = new Set<string>();
  const out: TupleEntry[] = [];
  for (const raw of providers.tuples) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) continue;
    const item = raw as Record<string, unknown>;
    if (typeof item.id !== "string" || seen.has(item.id)) continue;
    const pinned = CLOSED_TUPLES.get(item.id);
    if (!pinned) continue;
    const evidence = item.evidence as Record<string, unknown> | undefined;
    if (item.provider !== pinned.provider || item.url !== pinned.url || item.model !== pinned.model ||
        item.codec !== pinned.codec || item.credential !== pinned.credential ||
        !sameHeaders(item.headers, pinned.headers) || typeof item.prerequisites !== "string" ||
        !evidence || typeof evidence !== "object" ||
        typeof evidence.sha256 !== "string" || !DIGEST_RE.test(evidence.sha256) ||
        evidence.preflight_ok !== true || evidence.generation_ok !== true ||
        !Number.isInteger(evidence.output_tokens_cap) ||
        (evidence.output_tokens_cap as number) < 1 || (evidence.output_tokens_cap as number) > MAX_OUTPUT_TOKENS) {
      continue;
    }
    seen.add(item.id);
    out.push(Object.freeze({ ...pinned, prerequisites: item.prerequisites }));
  }
  return Object.freeze(out);
}

// Strict RFC 8259 JSON parser enforcing depth and rejecting duplicate object keys at any level.
export function parseStrictJson(text: string, maxDepth: number): unknown {
  let pos = 0;
  const len = text.length;
  function skipWs() {
    while (pos < len) {
      const c = text.charCodeAt(pos);
      if (c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0d) pos++;
      else break;
    }
  }
  function parseString(): string {
    if (text.charCodeAt(pos) !== 0x22) throw Error("malformed_protocol");
    const start = pos++;
    while (pos < len) {
      const c = text.charCodeAt(pos);
      if (c === 0x22) {
        pos++;
        return JSON.parse(text.slice(start, pos));
      }
      if (c === 0x5c) {
        pos += 2;
        if (pos > len) throw Error("malformed_protocol");
      } else if (c < 0x20) {
        throw Error("malformed_protocol");
      } else {
        pos++;
      }
    }
    throw Error("malformed_protocol");
  }
  function parseValue(depth: number): unknown {
    skipWs();
    if (pos >= len) throw Error("malformed_protocol");
    const c = text.charCodeAt(pos);
    if (c === 0x7b) { // {
      if (depth >= maxDepth) throw Error("malformed_protocol");
      pos++;
      skipWs();
      const obj: Record<string, unknown> = Object.create(null);
      const keys = new Set<string>();
      if (pos < len && text.charCodeAt(pos) === 0x7d) {
        pos++;
        return obj;
      }
      for (;;) {
        skipWs();
        const key = parseString();
        if (keys.has(key)) throw Error("malformed_protocol");
        keys.add(key);
        skipWs();
        if (text.charCodeAt(pos) !== 0x3a) throw Error("malformed_protocol");
        pos++;
        obj[key] = parseValue(depth + 1);
        skipWs();
        const sep = text.charCodeAt(pos);
        if (sep === 0x7d) { pos++; return obj; }
        if (sep !== 0x2c) throw Error("malformed_protocol");
        pos++;
      }
    }
    if (c === 0x5b) { // [
      if (depth >= maxDepth) throw Error("malformed_protocol");
      pos++;
      skipWs();
      const arr: unknown[] = [];
      if (pos < len && text.charCodeAt(pos) === 0x5d) {
        pos++;
        return arr;
      }
      for (;;) {
        arr.push(parseValue(depth + 1));
        skipWs();
        const sep = text.charCodeAt(pos);
        if (sep === 0x5d) { pos++; return arr; }
        if (sep !== 0x2c) throw Error("malformed_protocol");
        pos++;
      }
    }
    if (c === 0x22) return parseString();
    if (text.startsWith("true", pos)) { pos += 4; return true; }
    if (text.startsWith("false", pos)) { pos += 5; return false; }
    if (text.startsWith("null", pos)) { pos += 4; return null; }
    const m = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(text.slice(pos));
    if (!m) throw Error("malformed_protocol");
    pos += m[0].length;
    return Number(m[0]);
  }
  const value = parseValue(0);
  skipWs();
  if (pos !== len) throw Error("malformed_protocol");
  return value;
}

function hasKeys(obj: Record<string, unknown>, required: readonly string[]): boolean {
  const keys = Object.keys(obj);
  return keys.length === required.length && required.every(k => Object.prototype.hasOwnProperty.call(obj, k));
}

function parseBuildId(value: unknown): readonly [string, string] | undefined {
  if (!Array.isArray(value) || value.length !== 2) return undefined;
  if (parseDecimalU64(value[0]) === undefined || parseDecimalU64(value[1]) === undefined) return undefined;
  return [value[0], value[1]];
}

type Ticket = readonly [readonly [string, string], string, number, number];

function parseTicket(value: unknown): Ticket | undefined {
  if (!Array.isArray(value) || value.length !== 4) return undefined;
  const build = parseBuildId(value[0]);
  if (!build || parseDecimalU64(value[1]) === undefined) return undefined;
  const stage = value[2], attempt = value[3];
  if (!Number.isInteger(stage) || stage < 1 || stage > 0xffffffff) return undefined;
  if (!Number.isInteger(attempt) || attempt < 1 || attempt > MAX_ATTEMPTS) return undefined;
  return [build, value[1], stage, attempt];
}

function parseTarget(value: unknown): DisclosureView["target"] | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const t = value as Record<string, unknown>;
  if (!hasKeys(t, ["provider", "url", "model", "codec", "headers"])) return undefined;
  if (typeof t.provider !== "string" || typeof t.url !== "string" || typeof t.model !== "string" ||
      (t.codec !== "messages" && t.codec !== "responses") || !Array.isArray(t.headers)) return undefined;
  for (const h of t.headers) {
    if (!Array.isArray(h) || h.length !== 2 || typeof h[0] !== "string" || typeof h[1] !== "string") return undefined;
  }
  return {
    provider: t.provider,
    url: t.url,
    model: t.model,
    codec: t.codec,
    headers: t.headers as [string, string][],
  };
}

function nonNegInt(v: unknown, max = Number.MAX_SAFE_INTEGER): v is number {
  return typeof v === "number" && Number.isInteger(v) && v >= 0 && v <= max;
}

export function indexOfBytes(haystack: Uint8Array, needle: Uint8Array): number {
  if (needle.length === 0 || needle.length > haystack.length) return -1;
  const first = needle[0];
  const end = haystack.length - needle.length;
  outer: for (let i = 0; i <= end; i++) {
    if (haystack[i] !== first) continue;
    for (let j = 1; j < needle.length; j++) {
      if (haystack[i + j] !== needle[j]) continue outer;
    }
    return i;
  }
  return -1;
}

// Screen raw bytes, UTF-8 text and all decoded JSON strings/keys before handing data to Rust (R-SEC-22).
export function hasCredentialEcho(bytes: Uint8Array, key: string): boolean {
  if (!key) return false;
  const keyBytes = encoder.encode(key);
  if (indexOfBytes(bytes, keyBytes) >= 0) return true;
  const text = lossyDecoder.decode(bytes);
  if (text.includes(key)) return true;
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return false;
  }
  const stack: unknown[] = [parsed];
  const maxNodes = 200_000;
  for (let steps = 0; stack.length && steps < maxNodes; steps++) {
    const node = stack.pop();
    if (typeof node === "string") {
      if (node.includes(key)) return true;
      if (node.includes("%")) {
        try {
          if (decodeURIComponent(node).includes(key)) return true;
        } catch { /* partial escape; ignore */ }
      }
    } else if (Array.isArray(node)) {
      for (let i = 0; i < node.length; i++) stack.push(node[i]);
    } else if (node && typeof node === "object") {
      for (const [k, v] of Object.entries(node)) {
        if (k.includes(key)) return true;
        stack.push(v);
      }
    }
  }
  return false;
}

export function parseRetryAfter(value: string | null): number | null {
  if (value === null) return null;
  const trimmed = value.trim();
  if (/^\d+(?:\.\d+)?$/.test(trimmed)) {
    const ms = Math.ceil(Number(trimmed) * 1000);
    return Number.isFinite(ms) ? Math.min(MAX_RETRY_AFTER_MS, Math.max(0, ms)) : MAX_RETRY_AFTER_MS;
  }
  const at = Date.parse(trimmed);
  if (Number.isFinite(at)) {
    return Math.min(MAX_RETRY_AFTER_MS, Math.max(0, Math.ceil(at - Date.now())));
  }
  return null;
}

export function sanitizeSummaries(raw: unknown): readonly SafeSummary[] {
  if (!Array.isArray(raw)) return Object.freeze([]);
  const out: SafeSummary[] = [];
  const allowed = new Set([
    "ok", "provider_error", "malformed_protocol", "cancelled", "watchdog_stop", "browser_resource_limit",
  ]);
  for (const item of raw.slice(-SUMMARY_CAP)) {
    if (!item || typeof item !== "object" || Array.isArray(item)) continue;
    const rec = item as Record<string, unknown>;
    if (typeof rec.code === "string" && allowed.has(rec.code) &&
        nonNegInt(rec.attempts, MAX_ATTEMPTS) && nonNegInt(rec.elapsed_ms)) {
      out.push(Object.freeze({ code: rec.code, attempts: rec.attempts, elapsed_ms: rec.elapsed_ms }));
    }
  }
  return Object.freeze(out);
}

type Grant = {
  disclosure: DisclosureView;
  entry: TupleEntry;
  approvedAt: number;
  lastAttempt: number;
};

type InFlight = {
  id: Ticket;
  abort: AbortController;
  timer: number;
  timedOut: boolean;
  revoked: boolean;
};

export type PortEvents = {
  onDisclose(disclosure: DisclosureView): void;
  onTerminal(build: readonly [string, string], abort: Ticket | null, code: string): void;
  onMalformed(reason: string): void;
  getRevision(): string;
};

export class ProviderHost {
  #key?: string;
  #keyGeneration = 0n;
  #enabled = new Map<string, TupleEntry>();
  #tuples: readonly TupleEntry[] = Object.freeze([]);
  #port?: MessagePort;
  #pendingBuild?: readonly [string, string];
  #disclosed?: DisclosureView;
  #grant?: Grant;
  #inFlight?: InFlight;
  #summaries: readonly SafeSummary[] = Object.freeze([]);
  #events?: PortEvents;

  configure(manifest: Record<string, unknown> | undefined) {
    this.#tuples = enabledTuplesFromManifest(manifest);
    this.#enabled = new Map(this.#tuples.map(t => [t.id, t]));
  }

  get enabledTuples(): readonly TupleEntry[] {
    return this.#tuples;
  }

  get hasKey(): boolean {
    return this.#key !== undefined;
  }

  get keyGeneration(): string {
    return this.#keyGeneration.toString();
  }

  get summaries(): readonly SafeSummary[] {
    return this.#summaries;
  }

  updateSummaries(rawJson: string) {
    try {
      this.#summaries = sanitizeSummaries(JSON.parse(rawJson));
    } catch { /* ignore malformed summary list */ }
  }

  clearSummaries() {
    this.#summaries = Object.freeze([]);
  }

  setKey(next: string): boolean {
    if (!isValidKey(next)) throw Error("Key must be 1–4,096 visible ASCII characters with no spaces.");
    // Invalidate before aborting, then clear old key reference before accepting another (R-SEC-22).
    const revoked = this.invalidate();
    this.#key = undefined;
    this.#keyGeneration += 1n;
    this.#key = next;
    return revoked;
  }

  forgetKey(): boolean {
    const revoked = this.invalidate();
    this.#key = undefined;
    this.#keyGeneration += 1n;
    return revoked;
  }

  attach(port: MessagePort, events: PortEvents) {
    this.detach();
    this.#port = port;
    this.#events = events;
    port.onmessage = event => void this.#onPortMessage(event.data);
    port.onmessageerror = () => this.#handleMalformed("port message error");
  }

  detach() {
    this.invalidate();
    if (this.#port) {
      this.#port.onmessage = this.#port.onmessageerror = null;
      this.#port.close();
      this.#port = undefined;
    }
    this.#events = undefined;
  }

  dispose() {
    this.invalidate();
    this.#key = undefined;
    this.#keyGeneration += 1n;
    this.detach();
    this.clearSummaries();
  }

  sendBind(release: string, workerId: string) {
    if (!this.#port || parseDecimalU64(workerId) === undefined) throw Error("malformed_protocol");
    this.#postPort({ tag: "bind", protocol: "velme-web/1", release, worker: workerId });
  }

  approve(expected: DisclosureView) {
    if (!this.#port || !this.#disclosed) throw Error("stale_handle");
    const d = this.#disclosed;
    if (d.build[0] !== expected.build[0] || d.build[1] !== expected.build[1] ||
        d.revision !== expected.revision || d.key_generation !== expected.key_generation ||
        d.tuple !== expected.tuple) {
      throw Error("stale_handle");
    }
    const entry = this.#enabled.get(d.tuple);
    if (!entry || !this.#key || this.#keyGeneration.toString() !== d.key_generation ||
        this.#events?.getRevision() !== d.revision) {
      this.invalidate();
      throw Error("stale_handle");
    }
    this.#disclosed = undefined;
    this.#grant = { disclosure: d, entry, approvedAt: performance.now(), lastAttempt: 0 };
    this.#postPort({
      tag: "approve",
      build: d.build,
      revision: d.revision,
      key_generation: d.key_generation,
      tuple: d.tuple,
    });
  }

  // Always revoke authority on the dedicated port BEFORE aborting any in-flight Fetch (R-SEC-22).
  // Returns true when a live disclosure or grant was revoked on the port.
  invalidate(): boolean {
    const build = this.#pendingBuild;
    this.#pendingBuild = undefined;
    this.#disclosed = undefined;
    this.#grant = undefined;
    if (build && this.#port) {
      this.#postPort({ tag: "revoke", build });
    }
    this.#abortInFlight(true);
    return !!(build && this.#port);
  }

  finishBuild() {
    this.#pendingBuild = undefined;
    this.#disclosed = undefined;
    this.#grant = undefined;
    this.#abortInFlight(true);
  }

  #abortInFlight(revoked: boolean) {
    if (!this.#inFlight) return;
    const flight = this.#inFlight;
    this.#inFlight = undefined;
    flight.revoked = revoked;
    clearTimeout(flight.timer);
    flight.abort.abort();
  }

  #postPort(metaObj: Record<string, unknown>, body?: Uint8Array) {
    if (!this.#port) return;
    const meta = JSON.stringify(metaObj);
    if (body) this.#port.postMessage({ meta, body }, [body.buffer]);
    else this.#port.postMessage({ meta });
  }

  #handleMalformed(reason: string) {
    this.invalidate();
    this.#events?.onMalformed(reason);
  }

  async #onPortMessage(data: unknown) {
    if (!data || typeof data !== "object" || Array.isArray(data)) {
      return this.#handleMalformed("malformed_protocol");
    }
    const rec = data as Record<string, unknown>;
    if (Object.keys(rec).some(k => k !== "meta" && k !== "body") || typeof rec.meta !== "string") {
      return this.#handleMalformed("malformed_protocol");
    }
    if (encoder.encode(rec.meta).length > MAX_META_BYTES) {
      return this.#handleMalformed("malformed_protocol");
    }
    let frame: Record<string, unknown>;
    try {
      const parsed = parseStrictJson(rec.meta, MAX_META_DEPTH);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw Error("malformed_protocol");
      frame = parsed as Record<string, unknown>;
    } catch {
      return this.#handleMalformed("malformed_protocol");
    }
    const body = rec.body;
    if (frame.tag === "disclose") {
      if (body !== undefined) return this.#handleMalformed("malformed_protocol");
      if (!hasKeys(frame, [
        "tag", "build", "revision", "key_generation", "tuple", "target", "data", "charge_notice",
        "max_calls_per_build", "attempts", "build_ms", "attempt_ms", "request_bytes", "reply_bytes", "output_tokens",
      ])) return this.#handleMalformed("malformed_protocol");
      const build = parseBuildId(frame.build);
      const target = parseTarget(frame.target);
      if (!build || !target || parseDecimalU64(frame.revision) === undefined ||
          parseDecimalU64(frame.key_generation) === undefined || typeof frame.tuple !== "string" ||
          typeof frame.data !== "string" || typeof frame.charge_notice !== "string" ||
          !nonNegInt(frame.max_calls_per_build) || !nonNegInt(frame.attempts, MAX_ATTEMPTS) ||
          !nonNegInt(frame.build_ms, MAX_BUILD_MS) || !nonNegInt(frame.attempt_ms, MAX_ATTEMPT_MS) ||
          !nonNegInt(frame.request_bytes, MAX_REQUEST_BYTES) || !nonNegInt(frame.reply_bytes, MAX_REPLY_BYTES) ||
          !nonNegInt(frame.output_tokens, MAX_OUTPUT_TOKENS)) {
        return this.#handleMalformed("malformed_protocol");
      }
      const entry = this.#enabled.get(frame.tuple);
      if (!entry || target.provider !== entry.provider || target.url !== entry.url ||
          target.model !== entry.model || target.codec !== entry.codec ||
          !sameHeaders(target.headers, entry.headers)) {
        return this.#handleMalformed("malformed_protocol");
      }
      const disclosure: DisclosureView = {
        build,
        revision: frame.revision as string,
        key_generation: frame.key_generation as string,
        tuple: frame.tuple,
        target,
        data: frame.data,
        charge_notice: frame.charge_notice,
        max_calls_per_build: frame.max_calls_per_build,
        attempts: frame.attempts,
        build_ms: frame.build_ms,
        attempt_ms: frame.attempt_ms,
        request_bytes: frame.request_bytes,
        reply_bytes: frame.reply_bytes,
        output_tokens: frame.output_tokens,
      };
      this.#pendingBuild = build;
      this.#disclosed = disclosure;
      this.#events?.onDisclose(disclosure);
      return;
    }

    if (frame.tag === "terminal") {
      if (body !== undefined) return this.#handleMalformed("malformed_protocol");
      if (!hasKeys(frame, ["tag", "build", "abort", "code"])) return this.#handleMalformed("malformed_protocol");
      const build = parseBuildId(frame.build);
      const abort = frame.abort === null ? null : parseTicket(frame.abort);
      const code = frame.code;
      if (!build || (frame.abort !== null && !abort) ||
          typeof code !== "string" || !["malformed_protocol", "cancelled", "watchdog_stop", "browser_resource_limit"].includes(code)) {
        return this.#handleMalformed("malformed_protocol");
      }
      const current = this.#pendingBuild;
      if (!current || current[0] !== build[0] || current[1] !== build[1]) return;
      // Revoke locally first, then abort Fetch (R-SEC-22).
      this.#pendingBuild = undefined;
      this.#disclosed = undefined;
      this.#grant = undefined;
      this.#abortInFlight(true);
      this.#events?.onTerminal(build, abort ?? null, code);
      return;
    }

    if (frame.tag === "dispatch") {
      if (!(body instanceof Uint8Array) || !(body.buffer instanceof ArrayBuffer)) {
        return this.#handleMalformed("malformed_protocol");
      }
      if (!hasKeys(frame, ["tag", "id", "tuple", "method", "target", "timeout_ms"])) {
        return this.#handleMalformed("malformed_protocol");
      }
      const id = parseTicket(frame.id);
      const target = parseTarget(frame.target);
      if (!id || !target || typeof frame.tuple !== "string" || typeof frame.method !== "string" ||
          !nonNegInt(frame.timeout_ms, MAX_ATTEMPT_MS)) {
        return this.#handleMalformed("malformed_protocol");
      }
      const grant = this.#grant;
      if (!grant || this.#inFlight) {
        // Stale or concurrent dispatch: reject without attaching a key.
        if (grant) this.#postPort({ tag: "reply", id, outcome: { kind: "malformed" } });
        return;
      }
      const [build, revision, stage, attempt] = id;
      const d = grant.disclosure;
      if (build[0] !== d.build[0] || build[1] !== d.build[1] || revision !== d.revision) {
        return; // Stale build/revision.
      }
      // Recheck live page scope immediately before dispatch (R-SEC-22).
      if (this.#events?.getRevision() !== d.revision ||
          this.#keyGeneration.toString() !== d.key_generation ||
          !this.#key) {
        this.invalidate();
        return;
      }
      const elapsedMs = performance.now() - grant.approvedAt;
      const remainingBuildMs = Math.floor(d.build_ms - elapsedMs);
      if (frame.method !== "POST" || frame.tuple !== d.tuple ||
          stage > d.max_calls_per_build || attempt > d.attempts || attempt <= grant.lastAttempt ||
          frame.timeout_ms < 1 || frame.timeout_ms > d.attempt_ms || frame.timeout_ms > d.build_ms ||
          remainingBuildMs < 1) {
        this.#postPort({ tag: "reply", id, outcome: { kind: "malformed" } });
        return;
      }
      const entry = this.#enabled.get(frame.tuple);
      if (!entry || entry !== grant.entry ||
          target.provider !== entry.provider || target.url !== entry.url ||
          target.model !== entry.model || target.codec !== entry.codec ||
          !sameHeaders(target.headers, entry.headers)) {
        this.#postPort({ tag: "reply", id, outcome: { kind: "malformed" } });
        return;
      }
      if (!this.#validateRequestBody(body, entry, d, this.#key)) {
        this.#postPort({ tag: "reply", id, outcome: { kind: "malformed" } });
        return;
      }
      grant.lastAttempt = attempt;
      const effectiveTimeout = Math.min(frame.timeout_ms, remainingBuildMs);
      await this.#executeFetch(id, entry, body, effectiveTimeout, grant);
      return;
    }

    this.#handleMalformed("malformed_protocol");
  }

  #validateRequestBody(body: Uint8Array, entry: TupleEntry, d: DisclosureView, key: string): boolean {
    if (body.byteLength === 0 || body.byteLength > Math.min(MAX_REQUEST_BYTES, d.request_bytes)) return false;
    if (hasCredentialEcho(body, key)) return false;
    let text: string;
    let parsed: unknown;
    try {
      text = fatalDecoder.decode(body);
      parsed = parseStrictJson(text, 64);
    } catch {
      return false;
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return false;
    const obj = parsed as Record<string, unknown>;
    if (obj.model !== entry.model) return false;
    const tokenCap = Math.min(MAX_OUTPUT_TOKENS, d.output_tokens);
    if (entry.codec === "messages") {
      if (!Number.isInteger(obj.max_tokens) || (obj.max_tokens as number) < 1 || (obj.max_tokens as number) > tokenCap) {
        return false;
      }
    } else {
      if (!Number.isInteger(obj.max_output_tokens) || (obj.max_output_tokens as number) < 1 ||
          (obj.max_output_tokens as number) > tokenCap || obj.store !== false) {
        return false;
      }
    }
    return true;
  }

  async #executeFetch(id: Ticket, entry: TupleEntry, body: Uint8Array, timeoutMs: number, grant: Grant) {
    const keySnapshot = this.#key;
    if (!keySnapshot || this.#grant !== grant) {
      this.invalidate();
      return;
    }
    const headers = new Headers();
    for (const [k, v] of entry.headers) headers.set(k, v);
    if (entry.credential === "api_key") headers.set("x-api-key", keySnapshot);
    else headers.set("authorization", "Bearer " + keySnapshot);

    const abort = new AbortController();
    const flight: InFlight = { id, abort, timer: 0, timedOut: false, revoked: false };
    flight.timer = window.setTimeout(() => {
      flight.timedOut = true;
      abort.abort();
    }, timeoutMs);
    this.#inFlight = flight;

    const stillActive = () => this.#inFlight === flight && this.#grant === grant && !flight.revoked;

    try {
      const requestBody = body.buffer instanceof ArrayBuffer && body.byteOffset === 0 && body.byteLength === body.buffer.byteLength
        ? body
        : body.slice();
      const response = await fetch(entry.url, {
        method: "POST",
        headers,
        body: requestBody as unknown as BodyInit,
        redirect: "error",
        credentials: "omit",
        referrerPolicy: "no-referrer",
        cache: "no-store",
        signal: abort.signal,
      });
      if (!stillActive()) {
        await response.body?.cancel().catch(() => {});
        return;
      }
      if (response.status >= 300 && response.status <= 599) {
        await response.body?.cancel().catch(() => {});
        const retryAfter = parseRetryAfter(response.headers.get("retry-after"));
        this.#clearFlight(flight);
        this.#postPort({ tag: "reply", id, outcome: { kind: "http", status: response.status, retry_after_ms: retryAfter } });
        return;
      }
      if (response.status < 200 || response.status >= 300) {
        await response.body?.cancel().catch(() => {});
        this.#clearFlight(flight);
        this.#postPort({ tag: "reply", id, outcome: { kind: "malformed" } });
        return;
      }

      const cap = Math.min(MAX_REPLY_BYTES, grant.disclosure.reply_bytes);
      const bytes = await this.#readBounded(response, cap, flight, stillActive);
      if (!stillActive()) return;
      if (bytes === "too_large") {
        this.#clearFlight(flight);
        this.#postPort({ tag: "reply", id, outcome: { kind: "reply_too_large" } });
        return;
      }
      if (hasCredentialEcho(bytes, keySnapshot)) {
        bytes.fill(0);
        this.#clearFlight(flight);
        this.#postPort({ tag: "reply", id, outcome: { kind: "credential_echo" } });
        return;
      }
      this.#clearFlight(flight);
      this.#postPort({ tag: "reply", id, outcome: { kind: "success" } }, bytes);
    } catch {
      if (!stillActive()) return;
      const timedOut = flight.timedOut;
      this.#clearFlight(flight);
      this.#postPort({ tag: "reply", id, outcome: { kind: timedOut ? "timeout" : "unavailable" } });
    }
  }

  #clearFlight(flight: InFlight) {
    if (this.#inFlight === flight) this.#inFlight = undefined;
    clearTimeout(flight.timer);
  }

  async #readBounded(
    response: Response,
    cap: number,
    flight: InFlight,
    stillActive: () => boolean,
  ): Promise<Uint8Array | "too_large"> {
    if (!response.body) return new Uint8Array(0);
    const reader = response.body.getReader();
    const chunks: Uint8Array[] = [];
    let used = 0;
    try {
      for (let i = 0; i <= cap + 1; i++) {
        const { value, done } = await reader.read();
        if (!stillActive()) {
          chunks.length = 0;
          await reader.cancel().catch(() => {});
          return new Uint8Array(0);
        }
        if (done) {
          const out = new Uint8Array(used);
          let offset = 0;
          for (const chunk of chunks) {
            out.set(chunk, offset);
            offset += chunk.byteLength;
          }
          chunks.length = 0;
          return out;
        }
        if (!value || value.byteLength === 0) continue;
        if (value.byteLength > cap - used) {
          chunks.length = 0;
          await reader.cancel().catch(() => {});
          flight.abort.abort();
          return "too_large";
        }
        chunks.push(value);
        used += value.byteLength;
      }
      chunks.length = 0;
      await reader.cancel().catch(() => {});
      flight.abort.abort();
      return "too_large";
    } catch (error) {
      chunks.length = 0;
      await reader.cancel().catch(() => {});
      throw error;
    }
  }
}
