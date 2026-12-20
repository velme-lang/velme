// Run the same checked-in bytes and lifecycle probes in both production transports.
import { initSync, Pure } from "./velme_web.js";
import { loadLocked, decimal } from "./runtime.mjs";

function check(condition, name) {
  if (!condition) throw Error(name);
}

export async function exercise(wasm, build, fixture) {
  const utf8 = (text) => new TextEncoder().encode(text);
  const results = Object.create(null);
  function capture(test) {
    return {
      path: utf8(fixture.path), source: utf8(fixture.source), lock: utf8(fixture.lock),
      artifacts: fixture.artifacts.filter((_, i) => test.omit !== i).map(([id, text]) => [utf8(id), utf8(text)]),
    };
  }
  function load(test, options = {}) {
    const snapshot = capture(test);
    const result = loadLocked(wasm, build, snapshot, { roots: test.roots },
      { trace: true, limits: Object.fromEntries(fixture.limits), ...options });
    snapshot.source.fill(0);
    return result;
  }
  initSync({ module: wasm });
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
  const roots = utf8('{"roots":[' + '"",'.repeat(8388608) + '""],"events":[],"config":false,"limits":[]}');
  check(JSON.parse(decode(probe.load(pack([roots])))).failure?.reason === "resource_limit", "policy allocation");
  probe.free();
  for (const test of fixture.cases) {
    if (test.name === "watchdog") {
      // P9c2 R1: inject the core clock jump separately from terminating a Worker.
      const pure = new Pure();
      const data = capture(test);
      const policy = utf8(JSON.stringify({ roots: test.roots, config: false, events: [], limits: test.loadLimits }));
      const frame = pack([policy, data.path, data.source, data.lock, ...data.artifacts.flat()]);
      check(JSON.parse(decode(pure.load(frame))).ok, "watchdog admission");
      results[test.name] = decode(pure.call(0, utf8(test.input), utf8(JSON.stringify(test.limits)), true, 4));
      check(JSON.parse(results[test.name]).failure?.diagnostics[0].code === "VL0603", "injected watchdog");
      pure.free();
      continue;
    }
    const loaded = await load(test);
    if (!loaded.ok) {
      check(loaded.wire, test.name + " load: " + JSON.stringify(loaded));
      results[test.name] = loaded.wire;
      continue;
    }
    const program = loaded.value;
    try {
      const bytes = utf8(test.input);
      const task = program.call(0, bytes, { trace: true, limits: Object.fromEntries(test.limits) });
      bytes.fill(0);
      const busy = await program.call(0, bytes);
      check(busy.failure?.reason === "busy", "busy");
      const result = await task;
      check(result.wire, test.name + " call: " + JSON.stringify(result));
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
    check((await task).failure?.reason === reason, reason);
    check((await program.call(0, {})).failure?.reason === "disposed", "retired");
  }
  check((await load(item, { limits: { load_ms: 1 } })).failure?.reason === "deadline", "load timeout");
  await lateReplies(load, item, utf8(item.input));
  const wrongBuild = build.replace(/^./, (first) => first === "0" ? "1" : "0");
  const bad = await loadLocked(wasm, wrongBuild, {
    path: utf8(fixture.path), source: utf8(fixture.source), lock: utf8(fixture.lock), artifacts: [],
  }, { roots: item.roots });
  check(bad.failure?.reason === "transport", "build identity");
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
      const reply = await small.value.call(0, input, { trace });
      check(reply.failure?.reason === "resource_limit", "reply ceiling " + count);
    }
    check((await small.value.call(0, utf8(echo.input))).ok, "release reply budget");
  } finally { small.value.dispose(); }
}
