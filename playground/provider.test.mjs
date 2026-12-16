import assert from "node:assert/strict";
import test from "node:test";
import { gzipSync } from "node:zlib";
import {
  ProviderHost,
  enabledTuplesFromManifest,
  hasCredentialEcho,
  isValidKey,
  parseDecimalU64,
  parseRetryAfter,
  parseStrictJson,
  sanitizeSummaries,
} from "./provider.ts";

test("p7p2a canonical unsigned decimal u64 parsing rejects non-canonical and overflow values", () => {
  assert.equal(parseDecimalU64("0"), 0n);
  assert.equal(parseDecimalU64("18446744073709551615"), 18446744073709551615n);
  assert.equal(parseDecimalU64("9007199254740993"), 9007199254740993n);
  for (const bad of ["", "00", "01", "-1", "18446744073709551616", "1.0", 42, null, undefined]) {
    assert.equal(parseDecimalU64(bad), undefined, String(bad));
  }
});

test("p7p2a strict JSON parser rejects duplicate keys and depth above limit", () => {
  assert.deepEqual(parseStrictJson('{"a":1,"b":[2,3]}', 8), Object.assign(Object.create(null), { a: 1, b: [2, 3] }));
  assert.throws(() => parseStrictJson('{"a":1,"a":2}', 8));
  assert.throws(() => parseStrictJson('{"a":1,"\\u0061":2}', 8));
  assert.throws(() => parseStrictJson("[".repeat(9) + "0" + "]".repeat(9), 8));
  assert.doesNotThrow(() => parseStrictJson("[".repeat(8) + "0" + "]".repeat(8), 8));
});

test("p7p2a key validation enforces 1..4096 visible ASCII without spaces", () => {
  assert.equal(isValidKey("sk-ant-valid-123!~"), true);
  assert.equal(isValidKey("a".repeat(4096)), true);
  for (const bad of ["", "sk bad", "sk\t1", "sk\n1", "sk-é", "a".repeat(4097), "\x7f", "\x1f"]) {
    assert.equal(isValidKey(bad), false, JSON.stringify(bad));
  }
});

test("p7p2a credential echo screening catches raw bytes, UTF-8, JSON escapes and percent-encoding", () => {
  const key = "sk-velme-sentinel-9f8e7d6c5b4a";
  const enc = new TextEncoder();
  assert.equal(hasCredentialEcho(enc.encode('{"ok":"nothing here"}'), key), false);
  assert.equal(hasCredentialEcho(enc.encode("prefix " + key + " suffix"), key), true);
  assert.equal(hasCredentialEcho(new Uint8Array([0xff, 0xfe, ...enc.encode(key), 0xff]), key), true);
  // JSON unicode-escaped first letter
  assert.equal(hasCredentialEcho(enc.encode('{"body":"\\u0073k-velme-sentinel-9f8e7d6c5b4a"}'), key), true);
  // Percent-encoded inside JSON string
  assert.equal(hasCredentialEcho(enc.encode('{"body":"%73k-velme-sentinel-9f8e7d6c5b4a"}'), key), true);
});

test("p7p2a Retry-After rounds up and caps at 30000 ms", () => {
  assert.equal(parseRetryAfter(null), null);
  assert.equal(parseRetryAfter("0"), 0);
  assert.equal(parseRetryAfter("1.1"), 1100);
  assert.equal(parseRetryAfter("60"), 30000);
  assert.equal(parseRetryAfter("not-a-date"), null);
});

test("p7p2a manifest tuple admission rejects altered targets, unknown tuples and missing evidence", () => {
  const digest = "a".repeat(64);
  const valid = {
    id: "anthropic-messages-haiku-5-5",
    provider: "anthropic",
    url: "https://api.anthropic.com/v1/messages",
    model: "claude-haiku-5-5",
    codec: "messages",
    headers: [
      ["anthropic-version", "2023-06-01"],
      ["anthropic-dangerous-direct-browser-access", "true"],
      ["content-type", "application/json"],
    ],
    credential: "api_key",
    prerequisites: "Anthropic API key",
    evidence: { sha256: digest, preflight_ok: true, generation_ok: true, output_tokens_cap: 128 },
  };
  assert.equal(enabledTuplesFromManifest({ providers: { tuples: [valid] } }).length, 1);
  assert.equal(enabledTuplesFromManifest({ providers: { tuples: [] } }).length, 0);
  assert.equal(enabledTuplesFromManifest({ providers: { tuples: [{ ...valid, url: "https://evil.example/" }] } }).length, 0);
  assert.equal(enabledTuplesFromManifest({ providers: { tuples: [{ ...valid, model: "other" }] } }).length, 0);
  assert.equal(enabledTuplesFromManifest({ providers: { tuples: [{ ...valid, id: "anthropic-messages-custom" }] } }).length, 0);
  assert.equal(enabledTuplesFromManifest({
    providers: { tuples: [{ ...valid, evidence: { ...valid.evidence, preflight_ok: false } }] },
  }).length, 0);
});

test("p7p2a summaries are capped at 32 safe entries and drop unknown codes", () => {
  const raw = Array.from({ length: 40 }, (_, i) => ({
    code: i % 2 === 0 ? "ok" : "watchdog_stop",
    attempts: 1,
    elapsed_ms: i,
    extra: "should-be-stripped",
  }));
  const clean = sanitizeSummaries(raw);
  assert.equal(clean.length, 32);
  assert.equal(clean[0].elapsed_ms, 8);
  assert.deepEqual(Object.keys(clean[0]), ["code", "attempts", "elapsed_ms"]);
  assert.equal(sanitizeSummaries([{ code: "raw_error_body", attempts: 1, elapsed_ms: 1 }]).length, 0);
});

test("p7p2a ProviderHost stops streaming a decompressed gzip response past 1 MiB with body-free reply_too_large", async () => {
  const host = new ProviderHost();
  const digest = "b".repeat(64);
  host.configure({
    providers: {
      tuples: [{
        id: "anthropic-messages-haiku-5-5",
        provider: "anthropic",
        url: "https://api.anthropic.com/v1/messages",
        model: "claude-haiku-5-5",
        codec: "messages",
        headers: [
          ["anthropic-version", "2023-06-01"],
          ["anthropic-dangerous-direct-browser-access", "true"],
          ["content-type", "application/json"],
        ],
        credential: "api_key",
        prerequisites: "Anthropic API key",
        evidence: { sha256: digest, preflight_ok: true, generation_ok: true, output_tokens_cap: 128 },
      }],
    },
  });
  host.setKey("sk-velme-gzip-test-key");

  // Compress > 1 MiB into a small (~1 KiB) gzip payload and stream it through DecompressionStream.
  const huge = Buffer.alloc(1024 * 1024 + 512, 0x20);
  huge.write('{"a":1}', 0);
  const compressed = gzipSync(huge);
  assert(compressed.byteLength < 4096, "compressed payload should be small");

  const origWindow = globalThis.window;
  const origFetch = globalThis.fetch;
  globalThis.window = { setTimeout, clearTimeout };
  globalThis.fetch = async () => {
    const stream = new Blob([compressed]).stream().pipeThrough(new DecompressionStream("gzip"));
    return new Response(stream, { status: 200, headers: { "content-type": "application/json" } });
  };
  const ch = new MessageChannel();
  try {
    let disclosed;
    const replies = [];
    ch.port2.onmessage = ({ data }) => {
      const m = JSON.parse(data.meta);
      if (m.tag === "reply") replies.push({ m, hasBody: data.body !== undefined });
    };
    host.attach(ch.port1, {
      onDisclose: d => { disclosed = d; },
      onTerminal: () => {},
      onMalformed: reason => { throw Error(reason); },
      getRevision: () => "1",
    });
    const disclosureMeta = JSON.stringify({
      tag: "disclose",
      build: ["1", "1"],
      revision: "1",
      key_generation: host.keyGeneration,
      tuple: "anthropic-messages-haiku-5-5",
      target: {
        provider: "anthropic",
        url: "https://api.anthropic.com/v1/messages",
        model: "claude-haiku-5-5",
        codec: "messages",
        headers: [
          ["anthropic-version", "2023-06-01"],
          ["anthropic-dangerous-direct-browser-access", "true"],
          ["content-type", "application/json"],
        ],
      },
      data: "plan, types, checks and examples",
      charge_notice: "The provider may charge you for this build.",
      max_calls_per_build: 10,
      attempts: 6,
      build_ms: 90000,
      attempt_ms: 20000,
      request_bytes: 262144,
      reply_bytes: 1048576,
      output_tokens: 4096,
    });
    ch.port2.postMessage({ meta: disclosureMeta });
    for (let i = 0; i < 50 && !disclosed; i++) await new Promise(r => setTimeout(r, 10));
    assert(disclosed, "expected disclosure");
    host.approve(disclosed);
    const reqBody = new TextEncoder().encode(JSON.stringify({ model: "claude-haiku-5-5", max_tokens: 128 }));
    ch.port2.postMessage({
      meta: JSON.stringify({
        tag: "dispatch",
        id: [["1", "1"], "1", 1, 1],
        tuple: "anthropic-messages-haiku-5-5",
        method: "POST",
        target: disclosed.target,
        timeout_ms: 20000,
      }),
      body: reqBody,
    });
    for (let i = 0; i < 100 && !replies.length; i++) await new Promise(r => setTimeout(r, 10));
    assert.equal(replies.length, 1);
    assert.equal(replies[0].m.outcome.kind, "reply_too_large");
    assert.equal(replies[0].hasBody, false);
  } finally {
    host.dispose();
    ch.port1.close();
    ch.port2.close();
    globalThis.fetch = origFetch;
    globalThis.window = origWindow;
  }
});
