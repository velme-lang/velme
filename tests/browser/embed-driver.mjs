// Run the same checked-in bytes and lifecycle probes in both production transports.
import init, { Pure } from "./velme_web.js";
import { workshop } from "./workshop-driver.mjs";
import { createRuntime } from "@velme/runtime";
import * as runtimeEntry from "@velme/runtime";
import { defineBindings } from "@velme/runtime/generated";
import { bindings as reversedBindings } from "./reversed/bindings.mjs";
import * as domains from "./domains/bindings.mjs";
import * as nullable from "./optional/bindings.mjs";
import * as gridModule from "./grid/bindings.mjs";
import * as echoModule from "./echo/bindings.mjs";
import { loadLocked, decimal } from "./runtime.mjs";

// P9d2 arch F1 / D-348. Register at module evaluation, as generated code does.
// Digests cover the little-endian length followed by the exact UTF-8 body.
const versions = [
  ["velme-bindings/2", '["velme-bindings/2"]',
    "92eb0b1e27393f51b2441b43bde557213ea682159c95219140eab4ca0200e73e", "stale_binding"],
  ["velme-bindings/1", '["velme-bindings/1",2]',
    "5ac06d0fba3a9cabbfcc88db8c68f7f57cbcc88b3373c5d5d34456cb1d3a7b45", "stale_binding"],
  ["velme-bindings/1", '["velme-bindings/1",1]',
    "9061935f5a0e0026bfb6de32953eb57f0be7e7934cabf5f1f7692bdbf9e52854", "refused"],
].map(([format, body, digest, kind]) => {
  const bindings = { format, body, digest, slots: [] };
  defineBindings(bindings);
  return { bindings, kind };
});

function check(condition, name) {
  if (!condition) throw Error(name);
}

export async function exercise(wasm, build, fixture) {
  const utf8 = (text) => new TextEncoder().encode(text);
  const results = Object.create(null);
  function capture(test, data = fixture) {
    return {
      path: utf8(data.path), source: utf8(data.source), lock: utf8(data.lock),
      artifacts: data.artifacts.filter((_, i) => test.omit !== i).map(([id, text]) => [utf8(id), utf8(text)]),
    };
  }
  function load(test, options = {}) {
    const snapshot = capture(test, test.name.startsWith("domain-") ? fixture.domains : fixture);
    const result = loadLocked(wasm, build, snapshot, { roots: test.roots },
      { trace: true, limits: Object.fromEntries(test.loadLimits ?? fixture.limits), ...options });
    snapshot.source.fill(0);
    return result;
  }
  await init({ module_or_path: wasm });
  const decode = (bytes) => new TextDecoder().decode(bytes);
  function pack(sections) {
    const frame = new Uint8Array(sections.reduce((n, bytes) => n + bytes.length + 4, 0));
    const view = new DataView(frame.buffer);
    let at = 0;
    for (const bytes of sections) {
      view.setUint32(at, bytes.length, true);
      frame.set(bytes, at + 4);
      at += bytes.length + 4;
    }
    return frame;
  }
  // P9c2 R1: exercise the raw release export before the JS guard can intervene.
  const probe = new Pure();
  const roots = utf8('{"roots":[' + '"",'.repeat(8388608) + '""],"events":[]}');
  check(JSON.parse(decode(probe.load(pack([utf8('{"config":false,"limits":[]}'), roots])))).failure?.reason === "resource_limit", "policy allocation");
  probe.free();
  const unavailable = { examples_rerun: null, compiler_version: null, validation_cached: null,
    effective_limits: null, effects: null, grants: null };
  function p9d3_r2_f8_unavailable(result, reason, roots) {
    const expected = roots === undefined ? unavailable : roots.map(() => unavailable);
    check(result.failure?.reason === reason && JSON.stringify(result.trust) === JSON.stringify(expected),
      reason + " evidence");
  }
  async function p9_gate_b2_evidence_boundary() {
    const runtime = createRuntime(wasm, build);
    const roots = Array(1000).fill("A");
    const snapshot = capture({});
    const minimum = utf8(JSON.stringify({
      trust: roots.map(() => unavailable), ok: false, failure: { kind: "limit", reason: "resource_limit" },
    })).length;
    check(minimum === 126075, "minimum ordered evidence");
    const load = (policy, limits, signal) => runtime.loadLocked(snapshot, echoModule.bindings, policy,
      { limits, signal, trace: true });
    for (const message_bytes of [65536, minimum - 1, minimum, minimum + 1, minimum + 3]) {
      const selected = message_bytes >= minimum;
      for (const policy of [{ roots }, { roots, extra: true }]) {
        const reply = await load(policy, { message_bytes });
        const reason = message_bytes < minimum + 3 ? "resource_limit" : "malformed_frame";
        p9d3_r2_f8_unavailable(reply, reason, selected ? roots : ["A"]);
        if (selected) {
          check(utf8(reply.wire).length <= message_bytes && JSON.parse(reply.wire).trust.length === roots.length,
            "worker bounded policy reply " + message_bytes);
        }
      }
      const invalid = await load({ roots }, { max_fuel: 0, message_bytes });
      p9d3_r2_f8_unavailable(invalid, "resource_limit", selected ? roots : ["A"]);
      for (const early of [true, false]) {
        const abort = new AbortController();
        if (early) abort.abort();
        const task = load({ roots }, { message_bytes }, abort.signal);
        if (!early) abort.abort();
        p9d3_r2_f8_unavailable(await task, early || selected ? "cancelled" : "resource_limit",
          !early && selected ? roots : ["A"]);
      }
    }
    const live = await load({ roots }, { message_bytes: minimum, live_bytes: 4800000 });
    p9d3_r2_f8_unavailable(live, "resource_limit", ["A"]);
    const unknown = await load({ roots: ["Echo", "Unknown"] }, { message_bytes: 65536 });
    check(unknown.failure?.diagnostics?.[0].code === "VL0903" &&
      JSON.stringify(unknown.trust) === JSON.stringify([unavailable, unavailable]), "unknown root order");
  }
  await p9_gate_b2_evidence_boundary();
  for (const test of fixture.cases) {
    if (test.name === "watchdog") {
      // P9c2 R1: inject the core clock jump separately from terminating a Worker.
      const pure = new Pure();
      const data = capture(test);
      const policy = utf8(JSON.stringify({ config: false, limits: test.loadLimits }));
      const frame = pack([policy, utf8(JSON.stringify({ roots: test.roots, events: [] })), data.path, data.source, data.lock, ...data.artifacts.flat()]);
      const admission = JSON.parse(decode(pure.load(frame)));
      check(admission.ok, "watchdog admission");
      results[test.name + "-load"] = JSON.stringify(admission.trust);
      results[test.name] = decode(pure.call(0, utf8(test.input), utf8(JSON.stringify(test.limits)), true, 4));
      check(JSON.parse(results[test.name]).failure?.diagnostics[0].code === "VL0603", "injected watchdog");
      pure.free();
      continue;
    }
    const loaded = await load(test);
    // AC-EMB-16. Check the public envelope in addition to comparing the native wire.
    check(Array.isArray(loaded.trust) && loaded.trust.length > 0, "load evidence");
    if (test.name === "p9_gate_r7_snapshot_bounds") {
      // Snapshot capture fails before a worker can supply wire bytes.
      check(test.roots.length === 2 && !loaded.ok && !("wire" in loaded), test.name);
      p9d3_r2_f8_unavailable(loaded, "resource_limit", test.roots.slice(0, 1));
      results[test.name] = JSON.stringify(loaded);
      continue;
    }
    if (test.name === "p9d3_r2_f3_invalid_limits") {
      check(!loaded.ok && loaded.trust.length === test.roots.length, "invalid limits preserve root count");
    }
    if (!loaded.ok) {
      check(loaded.wire, test.name + " load: " + JSON.stringify(loaded));
      check(JSON.stringify(loaded.trust) === JSON.stringify(JSON.parse(loaded.wire).trust), "refused roots");
      results[test.name] = loaded.wire;
      continue;
    }
    // P9d3 R1 F12. Compare each ordered load with native before calling.
    results[test.name + "-load"] = JSON.stringify(loaded.trust);
    if (test.name === "ordered") {
      check(loaded.trust[0].compiler_version !== loaded.trust[1].compiler_version, "distinct versions");
    }
    const program = loaded.value;
    try {
      const bytes = utf8(test.input);
      const task = program.call(0, bytes, { trace: true, limits: Object.fromEntries(test.limits) });
      bytes.fill(0);
      const busy = await program.call(0, bytes);
      p9d3_r2_f8_unavailable(busy, "busy");
      const result = await task;
      check(result.wire, test.name + " call: " + JSON.stringify(result));
      const native = JSON.parse(result.wire);
      check(JSON.stringify(native.trust) === JSON.stringify(result.trust), "call evidence");
      check(result.trust.examples_rerun === false && result.trust.validation_cached === false, "direct validation");
      results[test.name] = result.wire;
      if (test.name === "maps") await inputPrecedence(program, load, test, utf8);
      if (test.name === "cap") {
        // P9c2 R1: the public failure must retain the stopped projection without trace opt-in.
        const stopped = await program.call(0, utf8('{"x":9007199254740993}'), { limits: { max_run_fuel: 1 } });
        const trace = stopped.failure?.trace;
        check(trace?.stopped && trace.goal.failure.code === "VL0611" &&
          trace.goal.inputs[0].value.text === "9007199254740993" &&
          !trace.goal.calls.length && !trace.goal.checks.length && !stopped.value, "default stopped trace");
        check(typeof trace.goal.fuel === "number" && typeof trace.goal.memory === "number" &&
          typeof trace.goal.start_us === "number", "stopped trace counters");
      }
      if (test.name === "exact") {
        const stopped = await program.call(0, utf8(test.input), { limits: { max_run_output_bytes: 1 } });
        check(stopped.failure?.trace?.goal.inputs[0].value.items[0].amount.text === "9007199254740993.5",
          "nested stopped trace decimal");
        const amount = decimal("900719925474099350e-2");
        const order = { items: [{ amount: amount.value, day: "2024-02-29" }] };
        const pending = program.call(0, { order });
        order.items.length = 0;
        const repeat = await pending;
        check(repeat.value?.items[0].amount.text === "9007199254740993.5", "exact decimal");
        check(String(result.bytes) === String(repeat.bytes), "owned input");
        // P9c2 R1: declaration order and numeric identity survive nested round trips.
        const reversed = { order: { items: [{ day: "2024-02-29", amount: amount.value }] } };
        for (const input of [reversed, { order: repeat.value }]) {
          check(String((await program.call(0, input)).bytes) === String(result.bytes), "record and decimal round trip");
        }
        // P9c2 R1: list preflight and escaped options preserve native diagnostics.
        const large = await program.call(0, { order: { items: Array(10001).fill(reversed.order.items[0]) } });
        const raw = await program.call(0, utf8('{"order":{"items":[' + '0,'.repeat(10000) + '0]}}'));
        check(large.failure?.diagnostics[0].code === "VL0606" &&
          JSON.stringify(large.failure) === JSON.stringify(raw.failure), "typed list bound");
        // P9c2 R2: the input byte ceiling precedes even a known list overflow.
        const day = "x".repeat(2000);
        const items = Array(10001).fill({ amount: decimal("1").value, day });
        const oversized = await program.call(0, { order: { items } });
        const entry = '{"amount":1,"day":"' + day + '"}';
        const encoded = utf8('{"order":{"items":[' + Array(items.length).fill(entry).join(",") + ']}}');
        const bytesResult = await program.call(0, encoded);
        check(oversized.failure?.diagnostics?.[0].code === "VL0902" &&
          JSON.stringify(oversized.failure) === JSON.stringify(bytesResult.failure), "input bytes before list");
        const escaped = await program.call(0, utf8(test.input), { limits: { max_fuel: "1\n" } });
        check(escaped.failure?.diagnostics[0].code === "VL0902", "escaped limit");
        const unknown = await program.call(0, reversed, { limits: { unknown: 1 } });
        check(unknown.failure?.diagnostics[0].code === "VL0902", "unknown call limit");
        // P9c2 R1: no rejected Promise or leaked busy slot for invalid signals.
        check((await program.call(0, reversed, { signal: {} })).failure?.reason === "malformed_frame", "signal");
        check((await program.call(0, reversed)).ok, "after bad signal");
        const cycle = {};
        cycle.loop = cycle;
        for (const input of [cycle, Array(2), { n: 1 }, Object.create({ order }),
          { get order() { throw Error("accessor"); } }, { text: "\ud800" }]) {
          check((await program.call(0, input)).failure?.reason === "malformed_frame", "preflight");
        }
        for (const text of [1, "01", "1e-29", "79228162514264337593543950336", "9".repeat(10000),
          "1" + "0".repeat(100000) + "1"]) {
          check(!decimal(text).ok, "invalid decimal");
        }
        const raise = await program.call(0, utf8(test.input), { limits: { max_run_fuel: 200001 } });
        check(raise.failure?.diagnostics[0].code === "VL0902", "raise");
      }
    } finally {
      program.dispose();
      program.dispose();
    }
    check((await program.call(0, {})).failure?.reason === "disposed", "disposed");
  }
  const echo = fixture.cases.find((c) => c.name === "exact");
  const runtime = createRuntime(wasm, build);
  const policy = { roots: ["Echo", "Divide"] };
  const bytes = utf8(echo.input);
  const decoded = echoModule.decode_i_4563686f(bytes);
  check(decoded.ok, "gate input");
  function abortOn(target, key, controller) {
    // Abort during capture while still returning the required own data property.
    return new Proxy(target, { getOwnPropertyDescriptor(object, name) {
      if (name === key) controller.abort();
      return Reflect.getOwnPropertyDescriptor(object, name);
    } });
  }
  async function p9_gate_r3_capture_abort(open) {
    const controller = new AbortController();
    const snapshot = abortOn(capture(echo), "source", controller);
    const reply = await open(snapshot, { signal: controller.signal });
    reply.value?.dispose();
    check(controller.signal.aborted && !reply.ok && !("value" in reply), "p9_gate_r3 capture");
    p9d3_r2_f8_unavailable(reply, "cancelled", policy.roots);
  }
  async function p9_gate_r4_hidden_limits(run, roots) {
    const hidden = (key, value) => Object.defineProperty({}, key, { value });
    for (const [options, path] of [
      [{ limits: hidden("max_fuel", 1) }, "$.limits.max_fuel"],
      [{ limits: hidden("message_bytes", 1) }, "$.limits.message_bytes"],
      [{ limits: hidden(Symbol(), 1) }, "$.limits.<symbol>"],
      [hidden("limits", { max_fuel: 1 }), "$.limits"],
    ]) {
      const reply = await run(options);
      if (roots) reply.value?.dispose();
      const error = reply.failure;
      check(!reply.ok && error.kind === "refused" && error.diagnostics?.length === 1 &&
        error.diagnostics[0].code === "VL0902" && error.diagnostics[0].path === path, "p9_gate_r4 " + path);
      p9d3_r2_f8_unavailable(reply, "invalid_input", roots);
    }
    const revoked = Proxy.revocable({}, {});
    revoked.revoke();
    const options = new Proxy({}, { getOwnPropertyDescriptor() { throw revoked.proxy; } });
    p9d3_r2_f8_unavailable(await run(options), "malformed_frame", roots);
  }
  for (const raw of [true, false]) {
    const open = (snapshot, options) => raw ? loadLocked(wasm, build, snapshot, policy, options)
      : runtime.loadLocked(snapshot, echoModule.bindings, policy, options);
    await p9_gate_r3_capture_abort(open);
    await p9_gate_r4_hidden_limits(options => open(capture(echo), options), ["Echo"]);
    const loaded = await open(capture(echo));
    check(loaded.ok, "gate admission");
    const program = loaded.value;
    const call = options => raw ? program.call(0, bytes, options) : program.goals.g_4563686f(decoded.value, options);
    try {
      await p9_gate_r4_hidden_limits(call);
      check((await call()).ok, "hidden limits leave program usable");
      const abort = new AbortController();
      const options = abortOn({ signal: abort.signal, trace: true }, "trace", abort);
      p9d3_r2_f8_unavailable(await call(options), "cancelled");
      p9d3_r2_f8_unavailable(await call(), "disposed");
    } finally { program.dispose(); }
  }
  async function p9_gate_r5_malformed_expectation() {
    for (const pair of [[0], [-1, "Echo"], [0x100000000, "Echo"]]) {
      const bindings = { ...echoModule.bindings, slots: [pair] };
      check(!Object.keys(defineBindings(bindings)).length, "p9_gate_r5 malformed slots");
      const missing = await runtime.loadLocked(capture({ omit: 1 }), bindings, policy);
      check(!missing.ok && missing.failure.diagnostics?.[0].code === "VL0701", "p9_gate_r5 missing Divide");
      const complete = await runtime.loadLocked(capture(echo), bindings, policy);
      p9d3_r2_f8_unavailable(complete, "malformed_frame", policy.roots);
    }
  }
  await p9_gate_r5_malformed_expectation();
  await domainValues(wasm, build, capture({}, fixture.domains));
  await optionalValues(wasm, build, capture({}, fixture.optional));
  await generatedLimits(wasm, build, capture({}, fixture.grid));
  await generated(wasm, build, capture(echo), echo, fixture.rawFrames, results["ordered-load"], fixture.limits);
  // Match ac_emb_03_escaped_policy_names against the same pinned Stage 1 bytes.
  const cart = fixture.cart;
  const snapshot = { path: utf8(cart.file), source: utf8(cart.source), lock: utf8(cart.lock),
    artifacts: cart.artifacts.map(({ id, text }) => [utf8(id), utf8(text)]) };
  const event = await loadLocked(wasm, build, snapshot,
    { roots: ["CartAdd"], events: [['add "x"', "CartAdd", "CartState", "AddEvent"]] });
  check(event.ok, "escaped event kind");
  event.value.dispose();
  const unknown = await loadLocked(wasm, build, snapshot, { roots: ['Mi"ss'] });
  check(unknown.failure?.diagnostics?.[0].code === "VL0903", "escaped unknown root");
  await reducedCeilings(wasm, build, capture, echo, load, utf8);
  const item = fixture.cases.find((c) => c.name === "maps");
  for (const reason of ["cancelled", "disposed", "deadline"]) {
    const { value: program } = await load(item);
    const abort = new AbortController();
    const options = { signal: abort.signal };
    if (reason === "deadline") options.limits = { run_ms: 1 };
    const task = program.call(0, utf8('{"xs":[' + "2,".repeat(9999) + "2]}"), options);
    if (reason === "cancelled") abort.abort();
    if (reason === "disposed") program.dispose();
    const failure = await task;
    p9d3_r2_f8_unavailable(failure, reason);
    p9d3_r2_f8_unavailable(await program.call(0, {}), "disposed");
  }
  p9d3_r2_f8_unavailable(await load(item, { limits: { load_ms: 1 } }), "deadline", item.roots);
  await lateReplies(load, item, utf8(item.input));
  const wrongBuild = build.replace(/^./, (first) => first === "0" ? "1" : "0");
  const bad = await loadLocked(wasm, wrongBuild, {
    path: utf8(fixture.path), source: utf8(fixture.source), lock: utf8(fixture.lock), artifacts: [],
  }, { roots: item.roots });
  p9d3_r2_f8_unavailable(bad, "transport", item.roots);
  results.workshop = await workshop(wasm, build, capture({}, fixture.workshop), fixture.workshop);
  return results;
}

// P9c2 R3: compare each typed refusal with core's verdict on the same document.
async function inputPrecedence(program, load, test, utf8) {
  const two = decimal("2").value;
  const xs = Array(10001).fill(two);
  const inner = [];
  let deep = inner;
  for (let i = 1; i < 130; i++) deep = [deep];
  async function compare(handle, input, expected, label) {
    const bytes = utf8(JSON.stringify(input, (_, value) => value === two ? 2 : value));
    const raw = await handle.call(0, bytes);
    const typed = await handle.call(0, input);
    check((raw.failure?.diagnostics?.[0]?.code ?? raw.failure?.reason) === expected &&
      JSON.stringify(typed.failure) === JSON.stringify(raw.failure), label);
  }
  await compare(program, { xs, ys: deep }, "VL0606", "list before depth");
  await compare(program, { xs: [deep, ...xs.slice(1)] }, "resource_limit", "depth inside first 10000 items");
  await compare(program, { xs: [...xs.slice(1), deep] }, "VL0606", "list at item 10001 before depth");
  const pad = "x".repeat(17 * 1024 * 1024);
  await compare(program, { ys: deep, pad }, "VL0902", "input bytes before depth");
  // P9c2 R4: even bytes below the physical frame cap count toward the input limit.
  // ac_emb_07_countSubtree_rejects_hidden_shapes_beyond_depth
  for (const bad of [Object.create({ inherited: true }), Object.assign([], { extra: true })]) {
    inner.push(bad);
    check((await program.call(0, { ys: deep })).failure?.reason === "malformed_frame", "countSubtree");
    inner.pop();
  }
  inner.push(pad);
  await compare(program, { ys: deep }, "VL0902", "input bytes inside deep subtree");
  const tight = await load(test, { limits: { live_bytes: 5 * 1024 * 1024 } });
  check(tight.ok, "slot probe admission");
  try {
    await compare(tight.value, { xs }, "VL0606", "list before slots");
    await compare(tight.value, { xs: xs.slice(1) }, "resource_limit", "slots at list bound");
  } finally { tight.value.dispose(); }
}

// Hold a real Worker reply across invalidation, then deliver it twice. This
// tests the receiver independently of the platform dropping terminated ports.
async function lateReplies(load, test, input) {
  const original = globalThis.Worker;
  const Real = original ?? (await import("node:worker_threads")).Worker;
  try {
    for (const reason of ["disposed", "deadline"]) {
      let deliver, held, terminated = false;
      const ready = new Promise((resolve) => { held = resolve; });
      globalThis.Worker = class {
        constructor(url, options) {
          this.port = new Real(url, { ...options, env: {}, execArgv: [] });
          const receive = (data) => {
            if (data.operation !== "call") return this.onmessage({ data });
            deliver = () => this.onmessage({ data });
            held();
          };
          if (this.port.on) {
            this.port.on("message", receive);
            this.port.on("error", () => this.onerror());
          } else {
            this.port.onmessage = ({ data }) => receive(data);
            this.port.onerror = () => this.onerror();
          }
        }
        postMessage(...args) { this.port.postMessage(...args); }
        terminate() { terminated = true; this.port.terminate(); }
      };
      const { value: program } = await load(test);
      const pending = program.call(0, input, reason === "deadline" ? { limits: { run_ms: 500 } } : {});
      await ready;
      if (reason === "disposed") program.dispose();
      const result = await pending;
      check(terminated && result.failure?.reason === reason, "terminal " + reason);
      deliver();
      deliver();
      check((await program.call(0, input)).failure?.reason === "disposed", "late " + reason);
    }
  } finally {
    if (original) globalThis.Worker = original;
    else delete globalThis.Worker;
  }
}

// The frozen fixtures (embed.json, embed-grid.json) keep the version that built them; a re-blessed one passes its own.
function p9_gate_b3_evidence(result, admitted, limits, builtBy = "0.5.0-alpha.1") {
  const expected = { ...admitted, effective_limits: { ...admitted.effective_limits, ...limits } };
  check(result.failure?.kind === "limit" && result.failure.reason === "resource_limit" &&
    result.trust.compiler_version === builtBy && result.trust.examples_rerun === false &&
    result.trust.validation_cached === false && JSON.stringify(result.trust.effects) === "[]" &&
    JSON.stringify(result.trust.grants) === "[]" && JSON.stringify(result.trust) === JSON.stringify(expected),
    "P9 gate B3 compact evidence " + JSON.stringify(result.trust));
}

// P9c2 R1: reject before copying to a Worker, including during synchronous preparation.
async function reducedCeilings(wasm, build, capture, echo, load, utf8) {
  const original = globalThis.Worker;
  let started = false;
  try {
    globalThis.Worker = class { constructor() { started = true; throw Error("unexpected Worker"); } };
    for (const limits of [{ message_bytes: 128 }, { snapshot_bytes: 128 }, { live_bytes: 4194304 }]) {
      check((await load(echo, { limits })).failure?.reason === "resource_limit", "load ceiling");
    }
    const attempt = (snapshot) => loadLocked(wasm, build, snapshot, { roots: echo.roots }, { limits: { load_ms: 100 } });
    for (const [key, size] of [["path", 1025], ["source", 262145], ["config", 65537], ["lock", 16777217]]) {
      const data = capture(echo);
      data[key] = new Uint8Array(size);
      check((await attempt(data)).failure?.reason === "resource_limit", key + " size");
    }
    const data = capture(echo);
    data.artifacts[0][1] = new Uint8Array(1114113);
    check((await attempt(data)).failure?.reason === "resource_limit", "artifact size");
    let read = false;
    Object.defineProperty(data, "path", { get() { read = true; } });
    check((await attempt(data)).failure?.reason === "malformed_frame" && !read, "snapshot accessor");
    // Advance the monotonic clock during validation, without sleeping.
    const now = performance.now.bind(performance);
    let offset = 0;
    Object.defineProperty(performance, "now", { value: () => now() + offset, configurable: true });
    try {
      const delayed = new Proxy(capture(echo), {
        getOwnPropertyDescriptor(object, key) {
          if (key === "path") offset = 120;
          return Object.getOwnPropertyDescriptor(object, key);
        },
      });
      check((await attempt(delayed)).failure?.reason === "deadline", "snapshot preparation deadline");
    } finally { delete performance.now; }
    check(!started, "no transfer");
  } finally {
    if (original) globalThis.Worker = original;
    else delete globalThis.Worker;
  }
  // P9c2 R1: failed loads must use the captured trace flag.
  const options = { trace: true };
  const pending = loadLocked(wasm, build, capture(echo), { roots: ["Missing"] }, options);
  options.trace = false;
  const missing = await pending;
  check(!missing.ok && missing.wire, "load options snapshot");
  const escaped = await load(echo, { limits: { max_fuel: "1\n" } });
  check(escaped.failure?.diagnostics[0].code === "VL0902", "escaped load limit");
  // P9d2 arch4 B3-3: ordinary unknown options still reach native validation.
  const unknown = await load(echo, { limits: { unknown: 1 } });
  check(unknown.failure?.diagnostics[0].code === "VL0902", "unknown load limit");
  // P9c2 R1: observe actual transfers. A diagnostic after a 16 MiB copy
  // is indistinguishable from a preflight rejection at the public API.
  const Real = original ?? (await import("node:worker_threads")).Worker;
  const transfers = [];
  globalThis.Worker = class extends Real {
    constructor(url, options) { super(url, { ...options, env: {}, execArgv: [] }); }
    postMessage(message, transfer) {
      if (message.operation === "call") transfers.push(message.input.byteLength);
      super.postMessage(message, transfer);
    }
  };
  let tight;
  try {
    tight = await load(echo, { limits: { live_bytes: 5 * 1024 * 1024 } });
    check(tight.ok, "live admission");
    const valid = utf8(echo.input);
    check((await tight.value.call(0, valid)).ok, "live baseline");
    const huge = await tight.value.call(0, new Uint8Array(16777217));
    check(huge.failure?.diagnostics[0].code === "VL0902", "input before transfer");
    const chunk = { amount: decimal("1").value, day: "x".repeat(1024 * 1024) };
    const typed = await tight.value.call(0, { order: { items: Array(17).fill(chunk) } });
    check(JSON.stringify(typed.failure) === JSON.stringify(huge.failure), "input bytes before working storage");
    check((await tight.value.call(0, new Uint8Array(1024 * 1024))).failure?.reason === "resource_limit", "live storage");
    check(transfers.length === 3 && transfers[0] === valid.length && transfers[1] === 0 && transfers[2] === 0,
      "bounded transfers");
  } finally {
    tight?.value?.dispose();
    if (original) globalThis.Worker = original;
    else delete globalThis.Worker;
  }
  // P9c2 R1: both JSON escaping and trace evidence count toward the complete reply.
  const small = await load(echo, { limits: { message_bytes: 16384 } });
  check(small.ok, "small admission");
  try {
    const items = Array(10001).fill({ amount: decimal("1").value, day: "2024-02-29" });
    const oversized = await small.value.call(0, { order: { items } });
    check(oversized.failure?.reason === "resource_limit", "message bytes before list");
    for (const [count, trace] of [[450, false], [200, true]]) {
      const item = '{"amount":1,"day":"2024-02-29"}';
      const input = utf8('{"order":{"items":[' + Array(count).fill(item).join(",") + ']}}');
      check(input.length < 16384, "bounded request");
      const limits = { max_run_fuel: 200000 };
      const reply = await small.value.call(0, input, { trace, limits });
      p9_gate_b3_evidence(reply, small.trust[0], { message_bytes: 16384, ...limits });
    }
    check((await small.value.call(0, utf8(echo.input))).ok, "release reply budget");
  } finally { small.value.dispose(); }
}

// AC-EMB-07. Exercise the public package in both hosts with a real signed-off lock.
async function generated(wasm, build, snapshot, test, rawFrames, ordered, limits) {
  const roots = ["Echo", "Divide"];
  const runtime = createRuntime(wasm, build);
  const b = echoModule;
  // P9d3 R1 F10. Before selection use one observation, then use the admitted policy.
  for (const [early, selected] of [[true, ["Echo"]], [true, roots], [false, ["Echo"]], [false, roots]]) {
    const abort = new AbortController();
    if (early) abort.abort();
    const task = runtime.loadLocked(snapshot, b.bindings, { roots: selected }, { signal: abort.signal });
    if (!early) abort.abort();
    const reply = await task;
    check(reply.failure?.reason === "cancelled" && reply.trust.length === (early ? 1 : selected.length),
      "cancelled root selection");
  }
  // P9d3 R1 F11. The last key exceeds the work budget even if added during freezing.
  function lateKey(target) {
    return new Proxy(target, {
      preventExtensions(value) {
        value.extra = true;
        return Reflect.preventExtensions(value);
      },
    });
  }
  for (const pair of [false, true]) {
    const cost = 128 * 1024 * 1024 - 16 - (pair ? 96 + 340 : 148);
    const body = ",".repeat(Math.floor(cost / 100)) + " ".repeat((cost % 100) / 4);
    for (const late of [false, true]) {
      const target = pair ? [0, "Echo"] : [];
      const value = late ? lateKey(target) : Object.assign(target, { extra: true });
      const bindings = { ...b.bindings, body, slots: pair ? [value] : value };
      defineBindings(bindings);
      const reply = await runtime.loadLocked(snapshot, bindings, { roots });
      check(reply.failure?.reason === "resource_limit", "descriptor own keys");
    }
  }
  let premature = false;
  const proxy = new Proxy(lateKey({ ...b.bindings }), {
    ownKeys(value) {
      if (Object.isExtensible(value)) premature = true;
      return Reflect.ownKeys(value);
    },
  });
  defineBindings(proxy);
  check(!premature && Object.isFrozen(proxy) && proxy.extra, "binding own keys");
  // P9d2 arch F1 / D-348
  check(!("defineBindings" in runtimeEntry), "registration leaked from main entry");
  const api = defineBindings(b.bindings);
  check(api === defineBindings(b.bindings) && api.i_4563686f === b.i_4563686f, "registration changed identity");
  const future = { ...b.bindings, format: "velme-bindings/2" };
  defineBindings(future);
  for (const { bindings, kind } of [...versions, { bindings: future, kind: "stale_binding" }]) {
    const reply = await runtime.loadLocked(snapshot, bindings, { roots });
    check(!reply.ok && reply.failure.kind === kind && !("value" in reply), "version " + JSON.stringify(reply.failure));
    if (kind === "stale_binding") {
      check(reply.failure.identities.expected === bindings.digest &&
        reply.failure.identities.actual === b.bindings.digest, "version identities");
    }
  }
  // P9d2 arch2 N3
  for (const body of [" ".repeat(32 * 1024 * 1024), "[" + "[],".repeat(710000) + "[]]"]) {
    const bindings = { ...b.bindings, body };
    defineBindings(bindings);
    check((await runtime.loadLocked(snapshot, bindings, { roots })).failure?.reason === "resource_limit", "descriptor");
  }
  // P9d2 arch3 N3: an array must never reach JSON.parse coercion.
  const wrapped = { ...b.bindings, body: [" ".repeat(32 * 1024 * 1024) + b.bindings.body] };
  check(!Object.keys(defineBindings(wrapped)).length, "wrapped descriptor exports");
  check((await runtime.loadLocked(snapshot, wrapped, { roots })).failure?.reason === "malformed_frame",
    "wrapped descriptor classification");
  const other = await import("./echo/bindings.mjs?other");
  const load = () => runtime.loadLocked(snapshot, b.bindings, { roots }, { transport: "worker", limits: Object.fromEntries(limits) });
  const input = new TextEncoder().encode(test.input);
  const decoded = b.decode_i_4563686f(input);
  check(decoded.ok && new TextDecoder().decode(b.encode_i_4563686f(decoded.value).value) === test.input, "exact input");
  const item = decoded.value.order.items[0];
  check(item.amount.text === "9007199254740993.5" && Object.isFrozen(item), "exact amount");
  check(!other.encode_i_4563686f(decoded.value).ok && !b.c_4f72646572({ items: [{ ...item }] }).ok, "nominal");
  for (const day of ["1900-02-29", "0000-12-31", "2024-02-30", "2020-1-01"]) {
    check(!b.c_4974656d({ ...item, day }).ok, "date");
  }
  check(!b.c_4974656d({ ...item, amount: 1 }).ok, "cast");
  // P9d2 review finding 1: same corpus as ac_emb_03_native_embedding_corpus.
  check(rawFrames.length > 0, "empty codec corpus");
  for (const { input, path, nativeNote, message } of rawFrames) {
    // P9d2 re-review: native paths are relative to the parameter except on JSON errors.
    if (nativeNote) {
      const pointer = nativeNote.split("`")[1];
      if (pointer) {
        const parts = pointer.slice(1).split("/");
        if (parts[0] !== "order") parts.unshift("order");
        if (message.includes("without the field")) parts.push(message.split("`").at(-2));
        const mapped = parts.map(k => /^\d+$/.test(k) ? "[" + k + "]" : "." + k).join("");
        check(path === "$" + mapped, "native pointer " + pointer);
      } else {
        const column = Number(nativeNote.split("column ")[1]);
        check(input.slice(0, column - 1).endsWith('"day":"\\ud800') && path === "$.order.items[0].day", "escape offset");
      }
    } else if (path !== null) {
      // Native canonicality errors have no pointer. Locate the noncanonical number token.
      const match = /^\{"order":\{"items":\[\{"amount":([^,]+),/.exec(input);
      check(match && decimal(match[1]).value?.text !== match[1] && path === "$.order.items[0].amount",
        "canonical number location");
    }
    const reply = b.decode_i_4563686f(new TextEncoder().encode(input));
    check(reply.ok === (path === null) && (reply.ok || reply.failure.diagnostics[0].path === path),
      "canonical " + input + " " + JSON.stringify(reply.failure));
  }
  for (let i = 0; i < 2; i++) {
    const result = await load();
    check(JSON.stringify(result.trust) === ordered, "ordered roots");
    check(result.ok, "generated load " + JSON.stringify(result.failure));
    const program = result.value;
    try {
      check(!("call" in program) && !("constructor" in program.goals) && program.digest === b.bindings.digest, "closed");
      const reply = await program.goals.g_4563686f(decoded.value);
      check(reply.trust.compiler_version === result.trust[roots.indexOf("Echo")].compiler_version, "generated trust");
      check(!("trust" in decoded) && !("trust" in b.i_4563686f(decoded.value)) &&
        !("trust" in b.encode_g_4563686f(reply.value)), "standalone values");
      check(reply.ok && b.encode_g_4563686f(reply.value).ok && reply.value.items[0].amount.text === item.amount.text, "Echo");
    } finally {
      program.dispose();
      program.dispose();
    }
  }
  // P9d2 review finding 4: both roots loaded above, only slot order changes.
  const stale = await runtime.loadLocked(snapshot, b.bindings, { roots: [...roots].reverse() });
  // P9d2 arch B3
  const { kind, identities, diagnostics, code, reason } = stale.failure;
  check(stale.trust.length === roots.length, "failed load evidence");
  check(!stale.ok && kind === "stale_binding" && identities.expected === b.bindings.digest &&
    identities.actual !== identities.expected && identities.actual === reversedBindings.digest &&
    !diagnostics && !code && !reason && !("value" in stale), "stale " + JSON.stringify(stale));
  check(!(await runtime.loadLocked(snapshot, b.bindings, { roots, extra: true })).ok, "strict policy");
}

// P9d2 arch B2: exercise the generated method, including lifecycle precedence.
async function generatedLimits(wasm, build, snapshot) {
  const runtime = createRuntime(wasm, build);
  const load = limits => runtime.loadLocked(snapshot, gridModule.bindings, { roots: ["Grid"] }, { limits });
  const one = decimal("1").value;
  const loaded = await load({});
  check(loaded.ok, "Grid load " + JSON.stringify(loaded.failure));
  const grid = loaded.value.goals.g_47726964;
  try {
    const pending = grid({ x: [[one]] });
    check((await grid(null)).failure?.reason === "busy" && (await pending).ok, "Grid busy");
    const rows = Array(10001).fill([one]);
    const large = await grid({ x: rows });
    check(large.failure?.kind === "limit" && large.failure.diagnostics?.[0].code === "VL0606", "Grid rows");
    const wide = decimal("1234567890123456789012345678").value;
    // P9d2 arch2 N2
    const bad = (await grid({ x: [["\ud800"]] })).failure;
    check(bad.reason === "invalid_input" && bad.diagnostics[0].code === "VL0902" &&
      bad.diagnostics[0].path === "$.x[0][0]", "surrogate path");
    // P9d2 arch2 B2a
    rows[10000] = [true];
    check((await grid({ x: rows })).failure?.diagnostics?.[0].code === "VL0606", "late type error");
    rows.push(...Array(100).fill(Array(6000).fill(wide)));
    check((await grid({ x: rows })).failure?.diagnostics?.[0].code === "VL0902", "late size limit");
    const repeated = Array(100).fill(Array(6000).fill(wide));
    for (const x of [repeated, Array(10001).fill(Array(60).fill(wide))]) {
      const reply = await grid({ x });
      check(reply.failure?.diagnostics?.[0].code === "VL0902", "Grid oversized " + JSON.stringify(reply.failure));
    }
    check(gridModule.i_47726964({ x: repeated }).failure?.reason === "resource_limit", "bounded constructor");
    check(gridModule.encode_g_47726964(repeated).failure?.reason === "resource_limit", "bounded codec");
  } finally {
    loaded.value.dispose();
  }
  check((await grid(null)).failure?.reason === "disposed", "Grid disposed");
  // P9d2 arch2 B2c
  const original = globalThis.Worker;
  const Real = original ?? (await import("node:worker_threads")).Worker;
  const decode = TextDecoder.prototype.decode;
  let succeeded = false, available, replyBytes;
  globalThis.Worker = class extends Real {
    constructor(url, options) {
      super(url, { ...options, env: {}, execArgv: [] });
      const inspect = reply => {
        if (reply.operation === "load") available = JSON.parse(new TextDecoder().decode(reply.bytes)).value.available;
        if (reply.operation === "call") {
          succeeded = JSON.parse(decode.call(new TextDecoder(), reply.bytes)).ok;
          replyBytes = reply.bytes.length;
        }
      };
      if (this.on) this.on("message", inspect);
      else this.addEventListener("message", event => inspect(event.data));
    }
  };
  let tight;
  try {
    tight = await load({ live_bytes: 5 * 1024 * 1024 });
  } finally {
    if (original) globalThis.Worker = original;
    else delete globalThis.Worker;
  }
  check(tight.ok, "Grid tight load");
  try {
    const call = tight.value.goals.g_47726964;
    const reply = await call({ x: [Array(6000).fill(one)] });
    check(succeeded, "Grid worker succeeded before conversion");
    p9_gate_b3_evidence(reply, tight.trust[0], { live_bytes: 5 * 1024 * 1024 });
    // P9 gate B3: the generated host cannot afford even the first full decode.
    const wide = decimal("1234567890123456789012345678").value;
    const limits = { max_run_fuel: 200000 };
    succeeded = false;
    let over, decoded = false;
    try {
      TextDecoder.prototype.decode = function (...args) { decoded = true; return decode.apply(this, args); };
      over = await call({ x: [Array(2000).fill(wide)] }, { trace: true, limits });
    } finally {
      TextDecoder.prototype.decode = decode;
    }
    check(succeeded && replyBytes * 7 > available, "Grid pre-decode " + [succeeded, replyBytes, available]);
    check(!decoded, "P9 gate B3 oversized reply reached TextDecoder");
    p9_gate_b3_evidence(over, tight.trust[0], { live_bytes: 5 * 1024 * 1024, ...limits });
    check((await call({ x: [[one]] })).ok, "Grid release");
  } finally {
    tight.value.dispose();
  }
  const small = await load({ message_bytes: 16384 });
  check(small.ok, "Grid reduced load");
  try {
    // P9d2 arch3 parity: compact Numbers pay their encoded message cost.
    const raw = await loadLocked(wasm, build, snapshot, { roots: ["Grid"] }, { limits: { message_bytes: 16384 } });
    check(raw.ok, "Grid internal load");
    try {
      const input = { x: [Array(170).fill(one)] };
      check((await raw.value.call(0, input)).ok, "Grid internal compact submission");
      check((await small.value.goals.g_47726964(input)).ok, "Grid generated compact submission");
    } finally {
      raw.value.dispose();
    }
    const result = await small.value.goals.g_47726964({ x: Array(100).fill(Array(100).fill(one)) });
    check(result.failure?.reason === "resource_limit", "Grid reduced message");
    // P9d2 arch2 B2b
    for (const symbols of [false, true]) {
      const object = { x: [] };
      for (let i = 0; i < 1024; i++) {
        Object.defineProperty(object, symbols ? Symbol() : String(i), { value: true });
      }
      let reads = 0;
      const input = new Proxy(object, { getOwnPropertyDescriptor() { reads++; throw Error("descriptor"); } });
      const reply = await small.value.goals.g_47726964(input);
      check(reply.failure?.reason === "resource_limit" && reads === 0, "hidden key preflight");
    }
    const extra = await small.value.goals.g_47726964({ ["x".repeat(16384)]: true });
    check(extra.failure?.reason === "resource_limit", "bounded diagnostic");
  } finally {
    small.value.dispose();
  }
}

// AC-EMB-10: native, Node and Chromium share the optional fixture.
async function optionalValues(wasm, build, snapshot) {
  const raw = await loadLocked(wasm, build, snapshot, { roots: ["Maybe"] });
  check(raw.ok, "Maybe numeric load");
  try {
    const reply = await raw.value.call(0, { x: [{ a: null, z: "x" }] });
    check(reply.ok && new TextDecoder().decode(reply.bytes) === '[{"z":"x","a":null}]',
      "Maybe numeric record order");
  } finally {
    raw.value.dispose();
  }

  const loaded = await createRuntime(wasm, build).loadLocked(snapshot, nullable.bindings, { roots: ["Maybe"] });
  check(loaded.ok && loaded.trust.length === 1, "Maybe load " + JSON.stringify(loaded.failure));
  const call = loaded.value.goals.g_4d61796265;
  try {
    for (const wire of ["null", "[]", '[null,{"z":"x","a":null},{"z":"y","a":[]},{"z":"z","a":[1,null]}]']) {
      const decoded = nullable.decode_g_4d61796265(new TextEncoder().encode(wire));
      check(decoded.ok && !("trust" in decoded), "Maybe decode " + wire);
      const reply = await call({ x: decoded.value });
      check(reply.ok && reply.trust, "Maybe call " + JSON.stringify(reply.failure));
      const encoded = nullable.encode_g_4d61796265(reply.value);
      check(encoded.ok && new TextDecoder().decode(encoded.value) === wire, "Maybe round trip " + wire);
    }
    for (const [input, message] of [[{}, "Missing field $.x"], [{ x: undefined }, "Use null for $.x instead of undefined"]]) {
      const reply = await call(input);
      const diagnostic = reply.failure?.diagnostics?.[0];
      check(reply.trust && reply.failure?.kind === "refused" && reply.failure.reason === "invalid_input" &&
        diagnostic?.code === "VL0902" && diagnostic.path === "$.x" && diagnostic.message === message, message);
    }
    for (const [fields, path] of [[{ z: "x" }, "$.a"], [{ z: "x", a: undefined }, "$.a"],
      [{ z: "x", a: [null, undefined] }, "$.a[1]"]]) {
      const failure = nullable.c_426f786564(fields).failure;
      check(failure?.reason === "invalid_input" && failure.diagnostics[0].path === path, "Boxed " + path);
    }
    check(nullable.c_426f786564({ z: null, a: null }).failure?.diagnostics[0].path === "$.z", "required Text");
    check(!nullable.decode_g_4d61796265(new TextEncoder().encode('[{"a":null,"z":"x"}]')).ok, "record order");
  } finally {
    loaded.value.dispose();
  }
}

// AC-EMB-15, AC-EMB-11. Exercise nested nominal records independently of native membership.
function p9_gate_c5_record_base() {
  const format = "velme-bindings/1";
  const fields = [["n", "Number"]];
  const nodes = [
    ["A", "where", "Number"], ["B", "where", "Number"],
    ["X", "where", ["record", fields]], ["Y", "where", ["record", fields]],
    ["R", "where", ["record", [["child", ["ref", "X"]], ["a", ["ref", "A"]],
      ["rows", ["list", ["optional", ["ref", "X"]]]]]]],
  ];
  const body = JSON.stringify([format, 1, null, null, null, null, [], nodes, []]);
  const b = defineBindings({ format, body, digest: "0".repeat(64), slots: [] });
  const n = decimal("19").value;
  const child = b.c_58({ n }).value;
  const a = b.c_41(n).value;
  const record = b.c_52({ child, a, rows: [null, child] }).value;
  const checkView = r => {
    const view = b.base_52(r).value;
    check(view !== r && view.child === r.child && view.a === r.a && view.rows === r.rows &&
      view.rows[1] === r.rows[1], "p9_gate_c5_record_base identity");
    check(Object.isFrozen(view) && !Reflect.set(view, "child", null) && view.child === r.child,
      "p9_gate_c5_record_base frozen");
    check(b.c_52(view).ok && b.c_52({ ...r }).ok, "p9_gate_c5_outer_field_bag");
  };
  checkView(record);
  const encoded = b.encode_t_52(record);
  const decoded = b.decode_t_52(encoded.value).value;
  check(decoded.child !== record.child && decoded.a !== record.a, "p9_gate_c5_fresh_decode");
  checkView(decoded);
  const invalid = (result, path) => {
    const error = result.failure;
    check(!result.ok && error.kind === "refused" && error.reason === "invalid_input" &&
      error.diagnostics[0].code === "VL0902" && error.diagnostics[0].path === path,
      "p9_gate_c5_nested_substitution " + path);
  };
  invalid(b.base_52({ ...record }), "$");
  invalid(b.encode_t_52({ ...record }), "$");
  for (const bad of [{ n }, b.c_59({ n }).value, { ...record.child }, new Proxy(record.child, {})]) {
    invalid(b.c_52({ ...record, child: bad }), "$.child");
    invalid(b.c_52({ ...record, rows: [null, bad] }), "$.rows[1]");
  }
  for (const bad of [n, b.c_42(n).value, { ...a }]) invalid(b.c_52({ ...record, a: bad }), "$.a");
}

// AC-EMB-11, AC-EMB-15. Access and codecs enforce provenance even through nullable fields.
async function domainValues(wasm, build, snapshot) {
  p9_gate_c5_record_base();
  const d = domains;
  const bytes = text => new TextEncoder().encode(text);
  const text = data => new TextDecoder().decode(data);
  const amount = decimal("19.50").value;
  const fields = { low: amount, high: amount, a: d.c_41(amount).value, b: d.c_42(amount).value,
    c: d.c_43("Z").value, d: d.c_44("Z").value, spare: [] };
  const row = d.c_526f77(fields).value;
  const wire = '{"low":19.5,"high":19.5,"a":19.5,"b":19.5,"c":"Z","d":"Z","spare":[]}';
  const invalid = (result, path) => check(!result.ok && !("trust" in result) &&
    result.failure.reason === "invalid_input" && result.failure.diagnostics[0].path === path, "domain " + path);
  check(Object.isFrozen(row) && d.base_41(fields.a).value === amount, "exact Decimal");
  for (const value of [19, "19", { ...amount }, new Proxy(amount, {})]) invalid(d.c_41(value), "$");
  invalid(d.c_43("\ud800"), "$");
  const view = d.base_526f77(row).value;
  check(Object.isFrozen(view) && view.a === fields.a && view.c === row.c && view.spare === row.spare &&
    d.c_526f77(view).ok, "immutable base");
  for (const [key, id, other] of [["a", "41", "b"], ["b", "42", "a"], ["c", "43", "d"], ["d", "44", "c"]]) {
    const value = fields[key];
    check(Object.isFrozen(value) && !Reflect.ownKeys(value).length, "opaque " + key);
    for (const bad of [fields[other], { ...value }, new Proxy(value, {}), d["base_" + id](value).value]) {
      invalid(d["base_" + id](bad), "$");
      invalid(d["encode_t_" + id](bad), "$");
      invalid(d.c_526f77({ ...fields, [key]: bad }), "$." + key);
    }
    invalid(d["c_" + id](fields[other]), "$");
  }
  for (const bad of [{ ...row }, new Proxy(row, {})]) {
    invalid(d.base_526f77(bad), "$");
    invalid(d.encode_i_4563686f({ orders: [row, null, bad] }), "$.orders[2]");
  }
  const input = { orders: [row, null, row] };
  const encoded = d.encode_i_4563686f(input);
  check(text(encoded.value) === '{"orders":[' + wire + ',null,' + wire + ']}', "base bytes");
  const decoded = d.decode_i_4563686f(encoded.value).value;
  check(decoded.orders[0].a !== fields.a && text(d.encode_i_4563686f(decoded).value) === text(encoded.value),
    "fresh nested identities");
  const raw = await loadLocked(wasm, build, snapshot, { roots: ["Echo", "Choices"] });
  check(raw.ok, "numeric domain load");
  try {
    const frame = bytes('{"xs":[' + '"",'.repeat(10000) + Array(17).fill('"' + "z".repeat(1024 * 1024) + '"').join(",") + ']}');
    const base = await raw.value.call(1, frame);
    check(base.failure?.diagnostics[0].code === "VL0902", "base bytes before list");
    const reversed = { spare: [], d: "Z", c: "Z", b: amount, a: amount, high: amount, low: amount };
    const ordered = await raw.value.call(0, { orders: [reversed] });
    check(ordered.ok && text(ordered.bytes) === "[" + wire + "]", "numeric domain declaration order");
    const noncanonical = await raw.value.call(0, bytes('{"orders":[' + wire.replace("19.5", "19.50") + ']}'));
    check(!noncanonical.ok, "raw domain decimal must be canonical");
  } finally { raw.value.dispose(); }
  const rejected = d.decode_t_43(bytes('"outside"')).value;
  check(d.c_43("outside").ok && text(d.encode_t_43(rejected).value) === '"outside"', "unchecked choices");
  // P9 gate B3: 450 entries, including a constrained row whose text expands on the wire.
  const selected = { ...snapshot, artifacts: snapshot.artifacts.filter(([, body]) =>
    ["Echo", "Choices"].includes(JSON.parse(text(body)).manifest.goal)) };
  const small = await createRuntime(wasm, build).loadLocked(selected, d.bindings,
    { roots: ["Echo", "Choices"] }, { limits: { message_bytes: 16384 } });
  check(small.ok, "domain reduced admission " + JSON.stringify(small.failure));
  try {
    const call = small.value.goals.g_4563686f;
    const orders = Array(450).fill(null);
    orders[0] = d.c_526f77({ ...fields, spare: ['"'.repeat(5000)] }).value;
    const request = d.encode_i_4563686f({ orders });
    check(request.ok && request.value.length < 16384, "bounded domain request");
    const limits = { max_run_fuel: 200000 };
    const failure = await call({ orders }, { limits });
    const builtBy = selected.artifacts.map(([, body]) => JSON.parse(text(body)).manifest)
      .find((manifest) => manifest.goal === "Echo").compiler_version;
    p9_gate_b3_evidence(failure, small.trust[0], { message_bytes: 16384, ...limits }, builtBy);
    check((await call({ orders: [row] })).ok, "domain reuse after compact reply");
  } finally { small.value.dispose(); }
  const loaded = await createRuntime(wasm, build).loadLocked(snapshot, d.bindings, { roots: ["Echo", "Choices"] });
  check(loaded.ok, "domain load");
  try {
    const call = loaded.value.goals.g_4563686f;
    // P9e2 review 2: the byte cap precedes a list overflow even in a skipped subtree.
    const choices = loaded.value.goals.g_43686f69636573;
    const empty = d.c_43("").value;
    const big = d.c_43("z".repeat(1024 * 1024)).value;
    const many = Array(10000).fill(empty);
    const tail = Array(17).fill(big);
    check((await choices({ xs: Array(10000).fill(fields.c) })).ok, "domain list at bound");
    check((await choices({ xs: [...many, big] })).failure?.diagnostics[0].code === "VL0606", "short overflow");
    const oversized = await choices({ xs: [...many, ...tail] });
    check(oversized.failure?.diagnostics[0].code === "VL0902", "domain bytes before list");
    const largeRow = d.c_526f77({ ...fields, c: big }).value;
    const nested = await call({ orders: [...Array(10000).fill(null), ...Array(17).fill(largeRow)] });
    check(nested.failure?.diagnostics[0].code === "VL0902", "nested domain bytes before list");
    const good = await call(input);
    check(good.ok && d.base_42(good.value[0].b).ok, "output identities");
    const returned = good.value[0];
    const returnedView = d.base_526f77(returned).value;
    check(returnedView.a === returned.a && returnedView.spare === returned.spare, "p9_gate_c5_output_view");
    const bad = d.c_526f77({ ...fields, c: rejected }).value;
    for (let i = 0; i < 2; i++) {
      const result = await call({ orders: [row, null, bad] });
      check(result.trust.compiler_version && result.failure.diagnostics[0].message.includes("orders[2].c"),
        "native membership every call");
    }
  } finally { loaded.value.dispose(); }
}
