// In-tree transport shared by Node and browser Workers (RFC 0009 §§4, 7).
const protocol = "velme-pure/1";
const MiB = 1024 * 1024;
const maxMessage = 32 * MiB;
const maxInput = 16 * MiB;
const fixed = 4 * MiB + 256; // Stack, data and terminal error (D-337).
const listLimit = Symbol("list");
const inputLimit = Symbol("input");
const maxTime = 300_000;
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });
const malformed = "malformed_frame";
const resource = "resource_limit";
const failure = (reason) => ({
  ok: false,
  failure: { kind: reason === "transport" ? "runtime_error"
    : [resource, "deadline"].includes(reason) ? "limit" : "refused", reason },
});
const decimals = new WeakMap();

// Keep coefficients as text, even when the integer fits in a JS number.
export function decimal(text) {
  if (typeof text !== "string" || text.length > maxMessage) return failure(malformed);
  const match = /^(-?)(0|[1-9][0-9]*)(?:\.([0-9]+))?(?:[eE]([+-]?[0-9]+))?$/u.exec(text);
  if (!match) return failure(malformed);
  const [, sign, whole, fraction = "", exponent = "0"] = match;
  const raw = (whole + fraction).replace(/^0+/, "");
  let end = raw.length;
  while (end > 0 && raw[end - 1] === "0") end--;
  const digits = raw.slice(0, end);
  let canonical = "0";
  if (digits) {
    const power = exponent.replace(/^([+-]?)0+/, "$1");
    if (power.length > 10) return failure(malformed);
    const scale = fraction.length - raw.length + digits.length - (Number(power) || 0);
    if (scale > 28 || digits.length + Math.max(0, -scale) > 29) return failure(malformed);
    const coefficient = digits + "0".repeat(Math.max(0, -scale));
    if (BigInt(coefficient) >= 1n << 96n) return failure(malformed);
    const padded = coefficient.padStart(scale + 1, "0");
    canonical = sign + (scale > 0 ? padded.slice(0, -scale) + "." + padded.slice(-scale) : coefficient);
  }
  const value = Object.freeze({ text: canonical });
  decimals.set(value, canonical);
  return { ok: true, value };
}

function data(object, key) {
  const field = Object.getOwnPropertyDescriptor(object, key);
  if (!field || !("value" in field)) throw malformed;
  return field.value;
}

function optional(object, key) {
  return Object.hasOwn(object, key) ? data(object, key) : undefined;
}

function checkDeadline(deadline) {
  if (performance.now() >= deadline) throw "deadline";
}

function cancellation(options) {
  const signal = optional(options, "signal");
  if (signal !== undefined) {
    const get = Object.getOwnPropertyDescriptor(AbortSignal.prototype, "aborted").get;
    if (get.call(signal)) throw "cancelled";
    if (typeof signal.addEventListener !== "function" || typeof signal.removeEventListener !== "function") throw malformed;
  }
  return signal;
}

// Capture synchronously. The stack holds one cursor per level, never a list of pending children.
function capture(input, max, frames, { metadata = false, fields, records, deadline, available } = {}) {
  const exhausted = metadata ? resource : inputLimit;
  const ceiling = metadata ? max : maxInput;
  let firstLimit;
  let slots = 0;
  const active = new Set();
  const stack = [{ value: input, fields }];
  let buffer = new Uint8Array(Math.min(max, 1024));
  let left = ceiling;
  function count(size) {
    if (size > left) throw exhausted;
    left -= size;
  }
  function write(text, size = text.length, quote = false) {
    const offset = ceiling - left;
    count(size);
    // Keep counting bytes after a structural limit or a failed reservation.
    if (firstLimit || !buffer) return;
    // Account for overlapping growth, the owned transfer and decoded slots
    // against the same pool, including repeated references.
    const capacity = Math.floor((available - slots * 96) / (metadata ? 4 : 3));
    if (offset + size > max || offset + size > capacity) {
      if (metadata) throw resource;
      buffer = null;
      return;
    }
    if (offset + size > buffer.length) {
      const larger = new Uint8Array(Math.min(max, capacity, Math.max(buffer.length * 2, offset + size)));
      larger.set(buffer);
      buffer = larger;
    }
    encoder.encodeInto(quote ? JSON.stringify(text) : text, buffer.subarray(offset));
  }
  function string(text) {
    if (text.length > left) throw exhausted;
    let size = 2;
    for (const character of text) {
      if ((size & 1023) === 0) checkDeadline(deadline);
      const scalar = character.codePointAt(0);
      if (scalar >= 0xd800 && scalar <= 0xdfff) throw malformed;
      if (scalar < 32) size += [8, 9, 10, 12, 13].includes(scalar) ? 2 : 6;
      else if (scalar === 34 || scalar === 92) size += 2;
      else size += scalar < 128 ? 1 : scalar < 2048 ? 2 : scalar < 65536 ? 3 : 4;
      if (size > left) throw exhausted;
    }
    write(text, size, true);
  }
  function scalar(value) {
    if (typeof value === "string") string(value);
    else if (typeof value === "boolean") write(String(value));
    else if (metadata && value === null) write("null");
    else if (!metadata && decimals.has(value)) write(decimals.get(value));
    else return false;
    return true;
  }
  // Core checks the entire input length before depth. Past the frame cap,
  // count punctuation up front and visit leaves without encoding or reserving slots.
  function countSubtree(root) {
    const pending = [];
    function visit(value) {
      if (scalar(value)) return;
      if (!value || typeof value !== "object" || active.has(value)) throw malformed;
      const keys = Array.isArray(value) ? null : Reflect.ownKeys(value);
      const length = keys ? keys.length : value.length;
      count(2 + Math.max(0, length - 1) + (keys ? length : 0));
      active.add(value);
      pending.push({ value, keys, length, index: 0 });
    }
    visit(root);
    while (pending.length) {
      checkDeadline(deadline);
      const frame = pending.at(-1);
      if (frame.index === frame.length) {
        active.delete(frame.value);
        pending.pop();
      } else {
        const key = frame.keys ? frame.keys[frame.index] : String(frame.index);
        if (typeof key !== "string") throw malformed;
        if (frame.keys) string(key);
        frame.index++;
        visit(data(frame.value, key));
      }
    }
  }
  while (stack.length) {
    checkDeadline(deadline);
    const frame = stack.at(-1);
    const { value } = frame;
    if (frame.index !== undefined) {
      if (frame.index === frame.length) {
        write(frame.array ? "]" : "}");
        active.delete(value);
        stack.pop();
      } else {
        // Core measures the comma before item 10,001, after all earlier children.
        if (!metadata && frame.array && frame.index === 10_000) firstLimit ??= listLimit;
        if (frame.index) write(",");
        const key = frame.array ? String(frame.index) : frame.keys[frame.index];
        if (!frame.array) {
          string(key);
          write(":");
        }
        const child = frame.array ? frame.fields : records?.[frame.fields?.[frame.index]?.[1]];
        frame.index++;
        stack.push({ value: data(value, key), fields: child });
      }
      continue;
    }
    if (!scalar(value)) {
      if (!value || typeof value !== "object" || active.has(value)) throw malformed;
      if (stack.length > frames) {
        if (metadata) throw resource;
        firstLimit ??= resource;
        countSubtree(value);
        stack.pop();
        continue;
      }
      frame.array = Array.isArray(value);
      if (frame.array) {
        if (value.length > left) throw exhausted;
        if ((slots + value.length) * 96 > available) {
          if (metadata) throw resource;
          buffer = null;
        }
        if (Object.getPrototypeOf(value) !== Array.prototype ||
            (buffer && Reflect.ownKeys(value).length !== value.length + 1)) throw malformed;
        frame.length = value.length;
      } else {
        if (![Object.prototype, null].includes(Object.getPrototypeOf(value))) throw malformed;
        frame.keys = Reflect.ownKeys(value);
        if (frame.keys.some((key) => typeof key !== "string")) throw malformed;
        // Keep invalid shapes intact for core diagnostics. Valid records and
        // argument objects are emitted in the admitted declaration order.
        if (frame.fields && frame.fields.length === frame.keys.length &&
            frame.fields.every(([key]) => Object.hasOwn(value, key))) {
          frame.keys = frame.fields.map(([key]) => key);
        } else frame.fields = undefined;
        frame.length = frame.keys.length;
      }
      slots += Math.max(1, frame.length);
      if (frame.length > left) throw exhausted;
      active.add(value);
      write(frame.array ? "[" : "{");
      frame.index = 0;
      continue;
    }
    stack.pop();
  }
  // max includes message and byte storage. Only decoded slots can exhaust
  // the buffer below that cap, and core reserves them after measuring.
  const size = ceiling - left;
  if (size > max) throw resource;
  if (firstLimit) throw firstLimit;
  if (!buffer) throw resource;
  return buffer.slice(0, size);
}

// Only JSON strings pass through unchanged. Quote each complete number token before decoding.
function exact(text, { trace = false } = {}) {
  // A Velme record field cannot start with $. Tag only unquoted tokens,
  // before JSON.parse can round a coefficient or confuse it with Text.
  const tagged = text.replace(/"(?:[^"\\]|\\.)*"|-?[0-9]+(?:\.[0-9]+)?/gu,
    (token) => token.startsWith('"') ? token : '{"$decimal":"' + token + '"}');
  // D-343: in a trace only a value subtree contains Velme numbers. Counters
  // and locations remain native integers.
  function decode(value, inValue) {
    if (!value || typeof value !== "object") return value;
    if (Object.hasOwn(value, "$decimal")) {
      return inValue ? decimal(value.$decimal).value : Number(value.$decimal);
    }
    for (const key of Object.keys(value)) value[key] = decode(value[key], inValue || key === "value");
    return Object.freeze(value);
  }
  return decode(JSON.parse(tagged), !trace);
}

function limits(options) {
  const object = optional(options, "limits") ?? {};
  return Object.keys(object).map((key) => {
    const value = data(object, key);
    return [key, typeof value === "string" || Number.isSafeInteger(value) ? String(value) : ""];
  });
}

function ceiling(pairs, name, outer) {
  const value = pairs.find(([key]) => key === name)?.[1];
  return value && /^[0-9]+$/.test(value) && +value > 0 && +value <= outer ? +value : outer;
}

function pack(snapshot, policy, reductions, max, available, deadline) {
  const config = optional(snapshot, "config");
  const meta = { roots: data(policy, "roots"), events: optional(policy, "events") ?? [],
    config: config !== undefined, limits: reductions };
  const sections = [];
  const snapshotMax = ceiling(reductions, "snapshot_bytes", maxMessage);
  let snapshotBytes = 20; // Four lengths and artifact count.
  let length = 4; // Metadata length prefix.
  let scratch = 4096;
  function add(bytes, cap, overhead = 0, copies = 0) {
    checkDeadline(deadline);
    if (!(bytes instanceof Uint8Array) || !(bytes.buffer instanceof ArrayBuffer)) throw malformed;
    if (bytes.length > cap) throw resource;
    length += bytes.length + 4;
    snapshotBytes += bytes.length + overhead;
    scratch += copies * bytes.length;
    if (snapshotBytes > snapshotMax || length > max || 2 * length + scratch > available) throw resource;
    sections.push(bytes);
  }
  const path = data(snapshot, "path");
  add(path, 1024, 0, 1);
  let components = 1;
  for (const byte of path) if (byte === 47 && ++components > 32) throw resource;
  add(data(snapshot, "source"), MiB / 4, 0, 32);
  if (config !== undefined) add(config, MiB / 16, 0, 8);
  add(data(snapshot, "lock"), 16 * MiB, 0, 4);
  const artifacts = data(snapshot, "artifacts");
  if (!Array.isArray(artifacts)) throw malformed;
  for (let i = 0; i < artifacts.length; i++) {
    const pair = data(artifacts, i);
    const id = data(pair, 0);
    scratch += 96;
    add(id, 67, 36 - id.length);
    add(data(pair, 1), MiB + MiB / 16);
  }
  const room = available - 2 * length - scratch;
  const metadata = capture(meta, Math.min(max - length, Math.floor(room / 4)), 128,
    { metadata: true, deadline, available: room });
  length += metadata.length;
  checkDeadline(deadline);
  const frame = new Uint8Array(length);
  const view = new DataView(frame.buffer);
  let offset = 0;
  function append(bytes) {
    checkDeadline(deadline);
    view.setUint32(offset, bytes.length, true);
    frame.set(bytes, offset + 4);
    offset += 4 + bytes.length;
  }
  append(metadata);
  for (const section of sections) append(section);
  return frame;
}

async function start() {
  const url = new URL("./pure-worker.mjs", import.meta.url);
  if (typeof Worker !== "undefined") return new Worker(url, { type: "module" });
  const { Worker: Thread } = await import("node:worker_threads");
  return new Thread(url, { env: {}, execArgv: [] });
}

// One transport per admitted program. Only this module owns the message port.
export function loadLocked(wasm, build, snapshot, policy, options = {}) {
  const started = performance.now();
  let frame, binary, reductions, max, frames, deadline, signal, trace, layout;
  try {
    reductions = limits(options);
    deadline = started + ceiling(reductions, "load_ms", maxTime);
    checkDeadline(deadline);
    signal = cancellation(options);
    trace = optional(options, "trace") === true;
    max = ceiling(reductions, "message_bytes", maxMessage);
    frames = ceiling(reductions, "frames", 128);
    const available = ceiling(reductions, "live_bytes", 128 * MiB) - fixed;
    if (!(wasm instanceof Uint8Array) || wasm.length > maxMessage || !/^[a-f0-9]{64}$/.test(build)) throw malformed;
    frame = pack(snapshot, policy, reductions, max, available, deadline);
    checkDeadline(deadline);
    binary = new Uint8Array(wasm);
    checkDeadline(deadline);
  } catch (error) {
    return Promise.resolve(failure(["deadline", "cancelled", resource].includes(error) ? error : malformed));
  }
  const identity = { protocol, build, instance: crypto.randomUUID(), binding: crypto.randomUUID() };
  let worker, pending, retired = false, sequence = 0;
  const runTime = ceiling(reductions, "run_ms", maxTime);
  function settle(result) {
    const request = pending;
    pending = undefined;
    clearTimeout(request.timer);
    if (request.signal) {
      EventTarget.prototype.removeEventListener.call(request.signal, "abort", request.cancel);
    }
    request.resolve(result);
  }
  function retire(reason) {
    if (retired) return;
    retired = true;
    worker?.terminate();
    if (pending) settle(failure(reason));
  }
  function fault() { retire("transport"); }
  function send(message, buffers) {
    try {
      worker.postMessage({ ...identity, sequence, operation: pending.operation, ...message }, buffers);
    } catch { fault(); }
  }
  function receive(reply) {
    if (retired || !pending || reply?.sequence !== sequence) return;
    // A queued Worker message can run before an overdue timer.
    if (performance.now() >= pending.deadline) return retire("deadline");
    if (Object.keys(identity).some((key) => reply[key] !== identity[key]) || reply.operation !== pending.operation) return fault();
    if (reply.operation === "hello") {
      pending.operation = "load";
      sequence++;
      send({ frame }, [frame.buffer]);
      frame = undefined;
      return;
    }
    try {
      if (!(reply.bytes instanceof Uint8Array) || reply.bytes.length > max) return fault();
      const wire = decoder.decode(reply.bytes);
      // Diagnostics contain integer locations. Leave the trace (and all its
      // unquoted Velme numbers) in the byte-exact test result.
      const traceAt = wire.indexOf(',"trace":{');
      const result = JSON.parse(traceAt < 0 ? wire : wire.slice(0, traceAt) + "}");
      if (result.failure?.reason === "deadline") return retire("deadline");
      if (reply.operation === "load" && result.ok) {
        layout = result.value;
        return settle({ ok: true, value: program });
      }
      if (reply.operation === "load") {
        settle(pending.trace ? { ...result, wire } : result);
        retire();
        return;
      }
      const outcome = result.ok ? { ok: true, value: exact(result.value), bytes: encoder.encode(result.value) }
        : { ok: false, failure: result.failure };
      if (result.failure?.diagnostics?.[0]?.code === "VL0611") {
        outcome.failure.trace = exact(wire, { trace: true }).trace;
      }
      if (pending.trace) outcome.wire = wire;
      settle(outcome);
    } catch { fault(); }
  }
  function request(operation, signal, deadline, trace, submit) {
    if (retired) return Promise.resolve(failure("disposed"));
    if (pending) return Promise.resolve(failure("busy"));
    if (sequence >= Number.MAX_SAFE_INTEGER) {
      fault();
      return Promise.resolve(failure("transport"));
    }
    return new Promise((resolve) => {
      sequence++;
      const cancel = () => retire("cancelled");
      pending = { operation, signal, cancel, trace, resolve, deadline,
        timer: setTimeout(() => retire("deadline"), Math.max(0, deadline - performance.now())) };
      try {
        checkDeadline(deadline);
        if (signal) EventTarget.prototype.addEventListener.call(signal, "abort", cancel, { once: true });
        submit();
      } catch (error) {
        if (error === "deadline") retire("deadline");
        else if (pending) settle(failure(error === resource ? resource : malformed));
      }
    });
  }
  const program = Object.freeze({
    call(slot, input, options = {}) {
      const started = performance.now();
      let pairs, signal, trace;
      try {
        pairs = limits(options);
        signal = cancellation(options);
        trace = optional(options, "trace") === true;
      } catch (error) { return Promise.resolve(failure(error === "cancelled" ? error : malformed)); }
      const deadline = started + ceiling(pairs, "run_ms", runTime);
      return request("call", signal, deadline, trace, () => {
        if (!Number.isSafeInteger(slot) || slot < 0 || slot > 0xffffffff) throw malformed;
        const available = layout.available;
        const limits = capture(pairs, Math.min(max, Math.floor(available / 4)), 128,
          { metadata: true, deadline, available });
        const room = available - limits.length * 4;
        const cap = Math.min(maxInput, max - limits.length, Math.floor(room / 3));
        let bytes, mode = 0;
        try {
          if (input instanceof Uint8Array) {
            if (!(input.buffer instanceof ArrayBuffer)) throw malformed;
            if (input.length > maxInput) throw inputLimit;
            if (input.length > cap) throw resource;
            bytes = new Uint8Array(input);
          } else {
            bytes = capture(input, cap, frames,
              { fields: layout.params[slot], records: layout.records, deadline, available: room });
          }
        } catch (error) {
          if (error !== inputLimit && error !== listLimit) throw error;
          // Let core select the native diagnostic before copying an oversized input.
          mode = error === listLimit ? 2 : 3;
          bytes = new Uint8Array();
        }
        checkDeadline(deadline);
        send({ slot, input: bytes, mode, limits, trace }, [bytes.buffer, limits.buffer]);
      });
    },
    dispose() { retire("disposed"); },
  });
  return request("hello", signal, deadline, trace, () => {
    start().then((port) => {
      if (retired) return port.terminate();
      worker = port;
      if (port.on) {
        port.on("message", receive);
        for (const event of ["exit", "error", "messageerror"]) port.on(event, fault);
      } else {
        port.onmessage = ({ data }) => receive(data);
        port.onerror = port.onmessageerror = fault;
      }
      send({ binary }, [binary.buffer]);
      binary = undefined;
    }).catch(fault);
  });
}
