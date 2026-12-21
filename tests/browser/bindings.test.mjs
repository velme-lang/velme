import assert from "node:assert/strict";
import { decimal } from "@velme/runtime";
import * as b from "./bindings.mjs";

const text = "🌍\n\"</script>&globalThis.executed=true";
for (const [source, expected] of [["-0", "0"], ["90071992547409935e-1", "9007199254740993.5"],
  ["79228162514264337593543950335", "79228162514264337593543950335"], ["1." + "0".repeat(29), "1"]]) {
  const fields = { constructor: text, ["__proto__"]: "safe", amount: decimal(source).value };
  const required = b.c_456e747279({ ...fields, amount: undefined }).failure;
  assert.equal(required.diagnostics[0].message, "Invalid input at $.amount");
  const entry = b.c_456e747279(fields).value;
  assert.equal(entry.__proto__, "safe");
  assert.equal(Object.getPrototypeOf(entry), null);
  const bytes = b.encode_t_456e747279(entry).value;
  assert.equal(new TextDecoder().decode(bytes), '{"constructor":' + JSON.stringify(text) + ',"__proto__":"safe","amount":' + expected + '}');
  assert.deepEqual(b.decode_t_456e747279(bytes).value, entry);
  assert.ok(b.i_4543484f({ x: entry }).ok);
  assert.ok(!b.i_4563686f({ x: entry }).ok);
  assert.ok(!b.c_456e747279({ ...fields, constructor: "\ud800" }).ok);
  const missing = b.c_456e747279({ amount: fields.amount });
  assert.equal(missing.failure.diagnostics[0].code, "VL0902");
  assert.equal(missing.failure.diagnostics[0].path, "$.constructor");
  assert.ok(!b.c_456e747279(Object.create(fields)).ok);
  const payload = b.c_53746570({ state: entry, intents: [] }).value;
  const event = { kind: "__proto__", payload };
  const id = "5f5f70726f746f5f5f";
  assert.ok(b["e_" + id](event).ok);
  assert.deepEqual(b["decode_e_" + id](b["encode_e_" + id](event).value).value.payload, payload);
  assert.ok(!b["e_" + id]({ kind: event.kind }).ok);
  assert.ok(!b["e_" + id]({ ...event, extra: true }).ok);
  assert.ok(!b["e_" + id]({ ...event, payload: { ...payload } }).ok);
}
for (const kind of ["reset", "</script>\n\"&"]) {
  const id = Buffer.from(kind).toString("hex");
  const event = b["e_" + id]({ kind });
  assert.ok(event.ok);
  assert.ok(!b["e_" + id]({ kind, payload: undefined }).ok);
  assert.ok(!b["e_" + id]({ kind: "unknown" }).ok);
  assert.equal(b["decode_e_" + id](b["encode_e_" + id](event.value).value).value.kind, kind);
}
assert.equal(globalThis.executed, undefined);

// P9d2 review finding 1: nested lists retain exact coefficients and empty rows.
const grid = new TextEncoder().encode("[[9007199254740993.5],[],[-1,2]]");
assert.deepEqual(b.encode_g_47726964(b.decode_g_47726964(grid).value).value, grid);

// P9d2 review finding 5: distinguish limits, malformed frames and invalid host values.
const sparse = b.encode_g_47726964([[,]]).failure;
assert.equal(sparse.reason, "invalid_input");
assert.equal(sparse.diagnostics[0].path, "$[0][0]");
const malformed = b.decode_g_47726964(new TextEncoder().encode("[[1.00]]")).failure;
assert.equal(malformed.reason, "malformed_frame");
assert.equal(malformed.diagnostics[0].path, "$[0][0]");
const large = b.c_456e747279({ constructor: "x".repeat(16 * 1024 * 1024),
  ["__proto__"]: "safe", amount: decimal("1").value });
// P9d2 arch B2: constructors charge bytes before returning a branded value.
assert.deepEqual(large.failure, { kind: "limit", reason: "resource_limit" });

// P9d2 arch2 N2
const surrogate = b.c_456e747279({ constructor: "\ud800", ["__proto__"]: "", amount: decimal("1").value }).failure;
assert.equal(surrogate.reason, "invalid_input");
assert.equal(surrogate.diagnostics[0].code, "VL0902");
assert.equal(surrogate.diagnostics[0].path, "$.constructor");
// P9d2 arch2 B2b
assert.equal(b.c_456e747279({ ["x".repeat(16 * 1024 * 1024)]: true }).failure.reason, "resource_limit");
// P9d2 arch2 B2c: one tree fits, two overlapping trees do not.
const row = "[" + "1,".repeat(9999) + "1]";
const frame = n => new TextEncoder().encode("[" + Array(n).fill(row).join(",") + "]");
assert.equal(b.decode_g_47726964(frame(72)).failure.reason, "resource_limit");
assert.ok(b.decode_g_47726964(frame(2)).ok);

// P9d2 arch2 N2: isolate typed Text capture. No call may cross the port.
import { createRuntime } from "@velme/runtime";
import { defineBindings } from "@velme/runtime/generated";
// P9d2 arch3 B2c-1: a shadowed length cannot hide the allocation.
const oversized = new Uint8Array(16 * 1024 * 1024 + 1);
Object.defineProperty(oversized, "length", { value: 1 });
assert.equal(b.decode_g_47726964(oversized).failure.reason, "resource_limit");

import { loadLocked } from "./runtime.mjs";
const original = globalThis.Worker;
let output;
let evidence;
let sent = false;
let submissions = 0;
let binarySize;
try {
  globalThis.Worker = class {
    postMessage(message) {
      submissions++;
      if (message.operation === "hello") binarySize = message.binary.byteLength;
      if (message.operation === "call") sent = true;
      const value = message.operation === "call" ? output :
        { available: 1000000, params: [[]], records: [], terminal: evidence && 512 };
      const trust = message.operation === "call" ? evidence : undefined;
      const bytes = new TextEncoder().encode(JSON.stringify({ trust, ok: true, value }));
      queueMicrotask(() => this.onmessage({ data: { ...message, bytes } }));
    }
    terminate() {}
  };
  const format = "velme-bindings/1";
  const body = JSON.stringify([format, 1, null, null, null, null, [["T", [["s", "Text"]], "Text"]], [], []]);
  const bindings = { format, body, digest: "0".repeat(64), slots: [[0, "T"]] };
  const api = defineBindings(bindings);
  const empty = new Uint8Array();
  const runtime = createRuntime(empty, bindings.digest);
  const loaded = await runtime.loadLocked({ path: empty, source: empty, lock: empty, artifacts: [] },
    bindings, { roots: ["T"] });
  assert.ok(loaded.ok);
  const input = { s: "\ud800" };
  const result = await loaded.value.goals.g_54(input);
  loaded.value.dispose();
  assert.equal(sent, false);
  assert.ok(result.trust);
  assert.deepEqual(result.failure, api.i_54(input).failure);
  assert.ok(!("trust" in api.i_54(input)));
  assert.equal(result.failure.reason, "invalid_input");
  assert.equal(result.failure.diagnostics[0].code, "VL0902");
  assert.equal(result.failure.diagnostics[0].path, "$.s");

  const snapshot = { path: empty, source: empty, lock: empty, artifacts: [] };
  const options = { limits: { frames: 1 } };
  // P9d2 arch4 B3-1: invalid representations never inspect the slot table.
  let readsBeforeAdmission = 0;
  const sparse = new Proxy(Array(1_400_000), {
    getOwnPropertyDescriptor(target, key) {
      if (key !== "length") readsBeforeAdmission++;
      return Reflect.getOwnPropertyDescriptor(target, key);
    },
    get(target, key) { readsBeforeAdmission++; return target[key]; },
  });
  const wrapped = { ...bindings, body: [body], slots: sparse };
  assert.equal(Object.keys(defineBindings(wrapped)).length, 0);
  assert.equal(Object.keys(defineBindings({ ...bindings, slots: sparse })).length, 0);
  assert.equal(readsBeforeAdmission, 0);

  // P9d2 arch4 iterators: registration, snapshot paths and artifacts use own indices.
  let iterations = 0;
  const poison = value => Object.defineProperty(value, Symbol.iterator, {
    value() { iterations++; throw Error("caller iterator"); },
  });
  const indexed = { ...bindings, slots: poison([poison([0, "T"])]) };
  assert.ok(defineBindings(indexed).i_54);
  assert.ok(Object.isFrozen(indexed) && Object.isFrozen(indexed.slots) && Object.isFrozen(indexed.slots[0]));
  const policy = { roots: ["T"] };
  const load = (data, options) => runtime.loadLocked(data, indexed, policy, options);
  const admitted = await load({ ...snapshot, path: poison(new Uint8Array([97])),
    artifacts: poison([poison([empty, empty])]) });
  assert.ok(admitted.ok);
  assert.equal(iterations, 0);
  submissions = 0;

  // P9d2 arch4 B3-2: reject shadowed lengths before the next section or Worker.
  const shadow = size => Object.defineProperty(new Uint8Array(size), "length", { value: 1 });
  const path = shadow(2 * 1024 * 1024);
  const guarded = new Proxy({ ...snapshot, path }, {
    getOwnPropertyDescriptor(target, key) {
      if (key === "source") readsBeforeAdmission++;
      return Reflect.getOwnPropertyDescriptor(target, key);
    },
  });
  assert.equal((await load(guarded)).failure.reason, "resource_limit");
  assert.equal(readsBeforeAdmission, 0);
  const large = createRuntime(shadow(32 * 1024 * 1024 + 1), bindings.digest);
  assert.equal((await large.loadLocked(snapshot, indexed, policy)).failure.reason, "resource_limit");
  assert.equal(submissions, 0);

  // P9d2 arch4 artifacts: refuse sparse collections and oversized pairs before index reads.
  assert.equal((await load({ ...snapshot, artifacts: sparse })).failure.reason, "resource_limit");
  assert.equal((await load({ ...snapshot, artifacts: [sparse] })).failure.reason, "malformed_frame");
  assert.equal(readsBeforeAdmission, 0);

  // P9d2 arch4 B3-3: no descriptor conversion on either side of the load boundary.
  const many = { message_bytes: 16384 };
  for (let i = 1; i < 20000; i++) many["k" + i] = 1;
  const limits = new Proxy(many, {
    getOwnPropertyDescriptor(target, key) {
      readsBeforeAdmission++;
      return Reflect.getOwnPropertyDescriptor(target, key);
    },
  });
  assert.equal((await load(snapshot, { limits })).failure.reason, "resource_limit");
  const invoke = admitted.value.goals.g_54;
  assert.equal((await invoke({ s: "ok" }, { limits })).failure.reason, "resource_limit");
  assert.equal(readsBeforeAdmission, 0);
  assert.equal(submissions, 0);
  admitted.value.dispose();

  // P9d2 arch4 tokens: never coerce build identities or parse oversized limit strings.
  const identity = { toString() { readsBeforeAdmission++; return bindings.digest; } };
  const invalid = createRuntime(empty, identity);
  assert.equal((await invalid.loadLocked(snapshot, indexed, policy)).failure.reason, "malformed_frame");
  assert.equal(readsBeforeAdmission, 0);
  assert.equal((await load(snapshot, { limits: { load_ms: "1".repeat(32 * 1024 * 1024 + 1) } }))
    .failure.reason, "resource_limit");
  assert.equal(submissions, 0);

  // P9d2 arch4 resize: a later snapshot trap cannot grow admitted sections.
  const wasm = new ArrayBuffer(8, { maxByteLength: 64 });
  const source = new ArrayBuffer(8, { maxByteLength: 64 });
  const resizing = new Proxy({ ...snapshot, source: new Uint8Array(source) }, {
    getOwnPropertyDescriptor(target, key) {
      if (key === "lock") {
        wasm.resize(64);
        source.resize(64);
      }
      return Reflect.getOwnPropertyDescriptor(target, key);
    },
  });
  const resized = await createRuntime(new Uint8Array(wasm), bindings.digest).loadLocked(resizing, indexed, policy);
  assert.ok(resized.ok);
  assert.equal(binarySize, 8);
  resized.value.dispose();

  // P9d2 arch4 arrays: a proxy get trap cannot replace the own array length.
  const row = new Proxy([decimal("1").value], {
    get(target, key) {
      if (key === "length") throw Error("shadowed length");
      return target[key];
    },
  });
  assert.ok(b.i_47726964({ x: [row] }).ok);

  // P9d2 arch3 B2c-2: fallback retains the outer collection.
  const raw = await loadLocked(empty, bindings.digest, snapshot, { roots: ["T"] }, options);
  const fields = n => Object.fromEntries(Array.from({ length: n }, (_, i) => ["k" + i, true]));
  let reads = 0;
  const child = new Proxy(fields(6000), { getOwnPropertyDescriptor() { reads++; throw Error(); } });
  assert.equal((await raw.value.call(0, { child, ...fields(4999) })).failure.reason, "resource_limit");
  assert.equal(reads, 0);
  raw.value.dispose();

  const limited = await runtime.loadLocked(snapshot, bindings, { roots: ["T"] }, options);
  const call = () => limited.value.goals.g_54({ s: "ok" });
  const decode = TextDecoder.prototype.decode;
  const freeze = Object.freeze;
  try {
    // P9d2 arch3 B2c-3: reject before decoding the reply.
    let decoded = false;
    TextDecoder.prototype.decode = function (...args) { decoded = true; return decode.apply(this, args); };
    output = " ".repeat(150000);
    assert.equal((await call()).failure.reason, "resource_limit");
    assert.equal(decoded, false);
    // P9d2 arch3 B2c-4: no Decimal construction below the physical frame limit.
    let constructed = 0;
    Object.freeze = value => {
      if (value?.text === "1") constructed++;
      return freeze(value);
    };
    output = "[[" + Array(500).fill("1").join(",") + "]]";
    assert.equal((await call()).failure.reason, "resource_limit");
    assert.equal(constructed, 0);
  } finally {
    Object.freeze = freeze;
    TextDecoder.prototype.decode = decode;
    limited.value.dispose();
  }
  // P9 gate B3: preserve the call's UTF-8 evidence without decoding the generated result.
  evidence = { examples_rerun: false, compiler_version: "vēlme%20", validation_cached: false,
    effective_limits: { max_run_fuel: 200000 }, effects: [], grants: [] };
  const reserved = await runtime.loadLocked(snapshot, bindings, { roots: ["T"] }, options);
  try {
    output = " ".repeat(150000);
    let decoded = false;
    TextDecoder.prototype.decode = function (...args) { decoded = true; return decode.apply(this, args); };
    const reply = await reserved.value.goals.g_54({ s: "ok" });
    assert.equal(reply.failure.reason, "resource_limit");
    assert.equal(decoded, false);
    assert.deepEqual(reply.trust, evidence);
  } finally {
    TextDecoder.prototype.decode = decode;
    reserved.value.dispose();
  }
} finally {
  if (original) globalThis.Worker = original;
  else delete globalThis.Worker;
}

// P9d2 arch2 B2b: reject extra array keys, including hidden ones.
for (const key of ["extra", Symbol("extra")]) {
  const rows = [[]];
  Object.defineProperty(rows, key, { value: true });
  assert.equal(b.encode_g_47726964(rows).failure.reason, "invalid_input");
}
const extras = [[]];
for (let i = 0; i < 10000; i++) extras["extra" + i] = true;
assert.equal(b.encode_g_47726964(extras).failure.reason, "invalid_input");

// P9d2 arch2 B2b: count hidden keys before even looking up a descriptor.
for (const symbols of [false, true]) {
  const object = {};
  for (let i = 0; i < 350000; i++) {
    Object.defineProperty(object, symbols ? Symbol() : String(i), { value: true });
  }
  let reads = 0;
  const input = new Proxy(object, { getOwnPropertyDescriptor() { reads++; throw Error("descriptor"); } });
  assert.equal(b.i_5a65726f(input).failure.reason, "resource_limit");
  assert.equal(reads, 0);
}
const hidden = Object.defineProperty({ x: [] }, "x", { enumerable: false });
assert.equal(b.i_47726964(hidden).failure.reason, "invalid_input");
const symbol = Symbol("x".repeat(100000));
assert.equal(b.i_5a65726f({ [symbol]: true }).failure.diagnostics[0].path, "$.<symbol>");

// AC-EMB-10 / D-351. A nullable payload is still required.
const clear = b.e_636c656172;
for (const payload of [null, [], [null, decimal("1").value]]) {
  const event = clear({ kind: "clear", payload });
  assert.ok(event.ok);
  const bytes = b.encode_e_636c656172(event.value).value;
  assert.deepEqual(b.decode_e_636c656172(bytes).value, event.value);
}
let reads = 0;
const accessor = { kind: "clear", get payload() { reads++; return null; } };
const index = Object.defineProperty([], "0", { enumerable: true, get() { reads++; return null; } });
for (const [input, path, message] of [
  [{ kind: "clear" }, "$.payload", "Missing field $.payload"],
  [{ kind: "clear", payload: undefined }, "$.payload", "Use null for $.payload instead of undefined"],
  [accessor, "$.payload"],
  [{ kind: "clear", payload: index }, "$.payload[0]"],
  [{ kind: "clear", payload: Array(1) }, "$.payload[0]"],
  [{ kind: "clear", payload: [undefined] }, "$.payload[0]"],
]) {
  const { failure } = clear(input);
  assert.equal(failure.kind, "refused");
  assert.equal(failure.reason, "invalid_input");
  assert.equal(failure.diagnostics[0].code, "VL0902");
  assert.equal(failure.diagnostics[0].path, path);
  if (message) assert.equal(failure.diagnostics[0].message, message);
}
assert.ok(!clear(Object.create(accessor)).ok);
assert.equal(reads, 0);
assert.ok(!b.e_7265736574({ kind: "reset", payload: null }).ok);

const n = decimal("19").value;
const r = b.c_58({ n }).value;
const s = b.c_59({ n }).value;
// AC-EMB-15, AC-EMB-11. Only the outer constructor accepts a structural field bag.
function p9_gate_c5_outer_field_bag() {
  const view = b.base_58(r).value;
  assert.ok(Object.isFrozen(view));
  assert.equal(Reflect.set(view, "n", null), false);
  assert.equal(view.n, r.n);
  assert.ok(b.c_59({ ...r }).ok);
  const input = { x: null, b: null, c: null, d: null, r, s, rows: [null, r], more: null };
  for (const capture of [b.i_56616c756573, b.encode_i_56616c756573]) {
    assert.ok(capture(input).ok);
    for (const bad of [{ n }, s, { ...r }, view]) {
      const { failure } = capture({ ...input, rows: [null, bad] });
      assert.equal(failure.kind, "refused");
      assert.equal(failure.reason, "invalid_input");
      assert.equal(failure.diagnostics[0].code, "VL0902");
      assert.equal(failure.diagnostics[0].path, "$.rows[1]");
    }
  }
}
p9_gate_c5_outer_field_bag();

// p9e2_rr2_cross_type_record_proxies
const plain = b.c_506c61696e({ n }).value;
for (const [construct, other] of [[b.c_58, plain], [b.c_506c61696e, r], [b.c_58, s], [b.c_59, r]]) {
  assert.ok(construct({ ...other }).ok);
  for (const value of [other, new Proxy(other, {})]) {
    assert.equal(construct(value).failure.diagnostics[0].path, "$");
  }
}
assert.ok(!b.c_59(r).ok && !b.base_59(r).ok && !b.encode_t_59(r).ok);
assert.ok(b.c_59(b.base_58(r).value).ok);
const foreign = await import("./bindings.mjs?foreign");
assert.ok(!foreign.c_59(r).ok && !foreign.base_58(r).ok && !foreign.base_41(b.c_41(n).value).ok);
for (const [key, id, other] of [["x", "41", "42"], ["b", "42", "41"], ["c", "43", "44"], ["d", "44", "43"]]) {
  const base = id < "43" ? n : "Z";
  const value = b["c_" + id](base).value;
  for (const bad of [b["c_" + other](base).value, base, { ...value }, new Proxy(value, {})]) {
    // P9e2 review 7: both pairs, including casts and proxy wrappers.
    assert.equal(b["base_" + id](bad).failure.reason, "invalid_input");
    assert.equal(b["encode_t_" + id](bad).failure.reason, "invalid_input");
    const input = { x: null, b: null, c: null, d: null, r, s, rows: null, more: null, [key]: [value, null, bad] };
    for (const check of [b.i_56616c756573, b.encode_i_56616c756573]) {
      assert.equal(check(input).failure.diagnostics[0].path, "$." + key + "[2]");
    }
  }
}

// P9e2 review 1: a transparent proxy cannot be used to reconstruct a record domain.
for (const [id, key, own, other] of [["58", "rows", r, s], ["59", "more", s, r]]) {
  assert.equal(b["c_" + id](new Proxy(other, {})).failure.reason, "invalid_input");
  for (const bad of [other, new Proxy(own, {}), new Proxy(other, {})]) {
    const input = { x: null, b: null, c: null, d: null, r, s, rows: null, more: null, [key]: [own, null, bad] };
    assert.equal(b.encode_i_56616c756573(input).failure.diagnostics[0].path, "$." + key + "[2]");
  }
}

// P9e2 review 3: inherited scalar registries cannot turn a record into Text.
const forged = {};
try {
  Object.prototype.values = new WeakMap([[forged, "Z"]]);
  assert.equal(b.encode_t_58(forged).failure.reason, "invalid_input");
  assert.ok(b.encode_t_58(r).ok);
} finally {
  delete Object.prototype.values;
}

// P9e2 review 3: an accessor descriptor must not inherit an authentic value.
const accessorInput = { get x() { throw Error("unexpected read"); }, b: null, c: null, d: null,
  r, s, rows: null, more: null };
const inherited = [b.c_41(n).value];
try {
  Object.prototype.value = inherited;
  assert.equal(b.i_56616c756573(accessorInput).failure.diagnostics[0].path, "$.x");
} finally {
  delete Object.prototype.value;
}
