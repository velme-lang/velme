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
const typedArray = Object.getPrototypeOf(Uint8Array.prototype);
const byteLength = Object.getOwnPropertyDescriptor(typedArray, "byteLength").get;
const byteOffset = Object.getOwnPropertyDescriptor(typedArray, "byteOffset").get;
const arrayBuffer = Object.getOwnPropertyDescriptor(typedArray, "buffer").get;
const aborted = Object.getOwnPropertyDescriptor(AbortSignal.prototype, "aborted").get;
const malformed = "malformed_frame";
const resource = "resource_limit";
const failure = (reason) => ({
  ok: false,
  failure: { kind: reason === "transport" ? "runtime_error"
    : [resource, "deadline"].includes(reason) ? "limit" : "refused", reason },
});
const decimals = new WeakMap();
// Shared only to refuse implicit reconstruction. Each module owns its positive brands.
const brandedRecords = new WeakSet();
// A frozen own key cannot be hidden by a proxy. It can only disqualify a
// constructor input, never authenticate one. The per-type registries do that.
const recordMarker = Symbol();
const scalarBases = new WeakMap();

function boxDomain(node, value) {
  const result = Object.freeze(Object.create(null));
  node.values.set(result, value);
  scalarBases.set(result, value);
  return result;
}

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
  if (!field || !Object.hasOwn(field, "value")) throw malformed;
  return field.value;
}

// Array length is a non-configurable own data property. Snapshot the bound once
// and read only own indices, never a caller's iterator or overridden methods.
function arrayLength(array) {
  if (!Array.isArray(array)) throw malformed;
  const length = data(array, "length");
  if (!Number.isSafeInteger(length) || length < 0 || length > 0xffffffff) throw malformed;
  return length;
}

// A later descriptor trap can resize a caller's buffer. Keep a fixed-length view.
function fixedView(bytes, size) {
  return new Uint8Array(arrayBuffer.call(bytes), byteOffset.call(bytes), size);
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
    if (aborted.call(signal)) throw "cancelled";
    if (typeof signal.addEventListener !== "function" || typeof signal.removeEventListener !== "function") throw malformed;
  }
  return signal;
}

// Capture synchronously. The stack holds one cursor per level, never a list of pending children.
function capture(input, max, frames, { metadata = false, fields, records, deadline, available, schema, selection } = {}) {
  const exhausted = metadata ? resource : inputLimit;
  const ceiling = metadata ? max : maxInput;
  let firstLimit;
  let slots = 0;
  const active = new Set();
  const stack = [{ __proto__: null, value: input, fields, type: schema?.type, path: "$" }];
  let buffer = new Uint8Array(Math.min(max, 1024));
  let left = ceiling;
  function childPath(parent, key, array = false) {
    // Allow for both escaped copies and the diagnostic envelope before joining.
    const cost = 128 + 12 * (parent.length + key.length + 2);
    if (cost > Math.min(schema.message ?? maxMessage, available - slots * 96 - (buffer?.length ?? 0))) throw resource;
    return parent + (array ? "[" + key + "]" : "." + key);
  }
  // JavaScript returns all caller-owned keys at once. Admit the count before
  // inspecting any key. Normal traversal charges the admitted slots below.
  function ownKeys(value, expected, retained = slots) {
    const keys = Reflect.ownKeys(value);
    if ((keys.length + retained) * 96 > available - (buffer?.length ?? 0)) throw resource;
    if (brandedRecords.has(value) && keys.at(-1) === recordMarker) keys.pop();
    // Expected keys contribute their actual encoded bytes during traversal.
    if (schema && (keys.length - expected) * 96 > (schema.message ?? maxMessage)) throw resource;
    return keys;
  }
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
      if (scalar >= 0xd800 && scalar <= 0xdfff) {
        if (schema && !firstLimit) throw new InvalidInput(stack.at(-1).path);
        throw malformed;
      }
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
    else if (value === null) write("null");
    else if (!metadata && decimals.has(value)) write(decimals.get(value));
    else return false;
    return true;
  }
  // Core checks the entire input length before depth. Past the frame cap,
  // count punctuation up front and visit leaves without encoding or reserving slots.
  function countSubtree(root) {
    const pending = [];
    let retained = slots;
    function visit(value) {
      // Count only. A prior limit has already won over late schema errors.
      if (schema && scalarBases.has(value)) value = scalarBases.get(value);
      if (scalar(value)) return;
      if (!value || typeof value !== "object" || active.has(value)) throw malformed;
      if ((pending.length + stack.length + 1) * 96 > available - (buffer?.length ?? 0)) throw resource;
      const items = Array.isArray(value) ? arrayLength(value) : undefined;
      if (items > left) throw exhausted;
      const own = ownKeys(value, items === undefined ? 0 : items + 1, retained);
      const keys = items === undefined ? own : null;
      retained += Math.max(1, keys?.length ?? 0);
      if (keys ? ![Object.prototype, null].includes(Object.getPrototypeOf(value)) ||
          keys.some(key => typeof key !== "string")
        : Object.getPrototypeOf(value) !== Array.prototype || own.length !== items + 1) throw malformed;
      const length = keys ? keys.length : items;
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
        retained -= Math.max(1, frame.keys?.length ?? 0);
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
  function finish(frame, result) {
    stack.pop();
    if (!schema?.copy) return;
    const parent = stack.at(-1);
    if (parent) parent.copy[frame.key] = result;
    else schema.value = result;
  }
  while (stack.length) {
    checkDeadline(deadline);
    const frame = stack.at(-1);
    const { value } = frame;
    if (frame.index !== undefined) {
      if (frame.index === frame.length) {
        write(frame.array ? "]" : "}");
        active.delete(value);
        if (frame.copy) {
          if (frame.brand) Object.defineProperty(frame.copy, recordMarker, { __proto__: null, value: true });
          Object.freeze(frame.copy);
          frame.brand?.add(frame.copy);
          if (frame.brand) brandedRecords.add(frame.copy);
        }
        finish(frame, frame.copy);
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
        if (!schema || firstLimit) stack.push({ __proto__: null, value: data(value, key), fields: child, key });
        else {
          const path = childPath(frame.path, key, frame.array);
          const field = Object.getOwnPropertyDescriptor(value, key);
          if (!field?.enumerable || !Object.hasOwn(field, "value")) throw new InvalidInput(path);
          const type = frame.array ? frame.type[1] : frame.fields[frame.index - 1][1];
          stack.push({ __proto__: null, value: field.value, key, type, path });
        }
      }
      continue;
    }
    if (firstLimit) {
      countSubtree(value);
      stack.pop();
      continue;
    }
    if (schema) schema.check(frame);
    if (!scalar(frame.value)) {
      if (!value || typeof value !== "object" || active.has(value)) throw malformed;
      if (stack.length > frames) {
        if (metadata || schema?.copy) throw resource;
        firstLimit ??= resource;
        countSubtree(value);
        stack.pop();
        continue;
      }
      frame.array = Array.isArray(value);
      if (frame.array) {
        frame.length = arrayLength(value);
        if (selection && stack.length === 2 && frame.key === "roots") selection.count = frame.length;
        if (frame.length > left) throw exhausted;
        if ((slots + frame.length) * 96 > available) {
          if (metadata) throw resource;
          buffer = null;
        }
        if (schema?.copy && (!buffer || frame.length > 10000)) throw resource;
        if (Object.getPrototypeOf(value) !== Array.prototype) throw malformed;
        const length = ownKeys(value, frame.length + 1).length;
        if (!schema && length !== frame.length + 1) throw malformed;
        // Missing indices are diagnosed at their precise path during traversal.
        if (schema && length > frame.length + 1) throw new InvalidInput(frame.path);
      } else {
        if (![Object.prototype, null].includes(Object.getPrototypeOf(value))) throw malformed;
        frame.keys = ownKeys(value, frame.fields?.length ?? 0);
        if (schema) {
          const names = new Set(frame.fields.map(([name]) => name));
          for (const key of frame.keys) {
            if (!names.has(key)) throw new InvalidInput(childPath(frame.path, typeof key === "symbol" ? "<symbol>" : key));
          }
          for (const key of names) {
            if (!Object.hasOwn(value, key)) {
              const path = childPath(frame.path, key);
              throw new InvalidInput(path, "Missing field " + path);
            }
          }
        }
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
      if (schema?.copy) {
        if (!buffer || slots * 96 > available) throw resource;
        frame.copy = frame.array ? [] : Object.create(null);
      }
      active.add(value);
      write(frame.array ? "[" : "{");
      frame.index = 0;
      continue;
    }
    finish(frame, frame.domain ? boxDomain(frame.domain, value) : value);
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

function limits(options, max, available, started, loading = false) {
  function read(field, key, room = available) {
    if (!field.enumerable) {
      // Bound the diagnostic before copying a caller-supplied key.
      const path = "$.limits";
      if (key === undefined) throw new InvalidInput(path);
      if (typeof key !== "string") key = "<symbol>";
      if (128 + 12 * (path.length + key.length + 1) > Math.min(max, room)) throw resource;
      throw new InvalidInput(path + "." + key);
    }
    if (!Object.hasOwn(field, "value")) throw malformed;
    return field.value;
  }
  const container = Object.getOwnPropertyDescriptor(options, "limits");
  const object = (container && read(container)) ?? {};
  if (typeof object !== "object" || Array.isArray(object)) throw malformed;
  const keys = Reflect.ownKeys(object);
  // Bound the pair list before looking up even the first option.
  if (keys.length > 10_000 || keys.length * 96 > available || keys.length * 8 > max) throw resource;
  const room = available - keys.length * 96;
  if (loading) {
    const field = Object.getOwnPropertyDescriptor(object, "message_bytes");
    const bound = field && read(field, "message_bytes", room);
    if (typeof bound === "string" && bound.length > max) throw resource;
    if (typeof bound === "string" || Number.isSafeInteger(bound)) max = reduced(String(bound), max);
    if (keys.length * 8 > max) throw resource;
  }
  const pairs = [];
  let left = max;
  for (const key of keys) {
    checkDeadline(started + maxTime);
    if (typeof key === "string" && key.length > left) throw resource;
    const field = Object.getOwnPropertyDescriptor(object, key);
    if (!field || (typeof key !== "string" && field.enumerable)) continue;
    const value = read(field, key, room);
    const token = typeof value === "string" || Number.isSafeInteger(value) ? String(value) : "";
    left -= key.length + token.length;
    if (left < 0) throw resource;
    pairs.push([key, token]);
  }
  return pairs;
}

function ceiling(pairs, name, outer) {
  return reduced(pairs.find(([key]) => key === name)?.[1], outer);
}

function reduced(value, outer) {
  return value && /^[0-9]+$/.test(value) && +value > 0 && +value <= outer ? +value : outer;
}

function pack(snapshot, policy, reductions, max, available, deadline, expected, roots) {
  const sections = [];
  const snapshotMax = ceiling(reductions, "snapshot_bytes", maxMessage);
  let snapshotBytes = 20; // Four lengths and artifact count.
  let length = 4; // Metadata length prefix.
  let scratch = 4096;
  function add(bytes, cap, overhead = 0, copies = 0) {
    checkDeadline(deadline);
    if (!(bytes instanceof Uint8Array) || !(arrayBuffer.call(bytes) instanceof ArrayBuffer)) throw malformed;
    const size = byteLength.call(bytes);
    if (size > cap) throw resource;
    length += size + 4;
    snapshotBytes += size + overhead;
    scratch += copies * size;
    if (snapshotBytes > snapshotMax || length > max || 2 * length + scratch > available) throw resource;
    sections.push(fixedView(bytes, size));
    return size;
  }
  const path = data(snapshot, "path");
  const pathSize = add(path, 1024, 0, 1);
  let components = 1;
  for (let i = 0; i < pathSize; i++) {
    checkDeadline(deadline);
    if (path[i] === 47 && ++components > 32) throw resource;
  }
  add(data(snapshot, "source"), MiB / 4, 0, 32);
  const config = optional(snapshot, "config");
  const meta = { expected, config: config !== undefined, limits: reductions };
  if (config !== undefined) add(config, MiB / 16, 0, 8);
  add(data(snapshot, "lock"), 16 * MiB, 0, 4);
  const artifacts = data(snapshot, "artifacts");
  const count = arrayLength(artifacts);
  if (snapshotBytes + count * 36 > snapshotMax || length + count * 8 > max ||
      2 * length + scratch + count * 96 > available) throw resource;
  scratch += count * 96;
  for (let i = 0; i < count; i++) {
    const pair = data(artifacts, i);
    if (arrayLength(pair) !== 2) throw malformed;
    const id = data(pair, 0);
    add(id, 67, 36 - byteLength.call(id));
    add(data(pair, 1), MiB + MiB / 16);
  }
  const admitted = {};
  const selection = capture(policy, max - length, 128, { metadata: true, deadline, available, selection: admitted });
  const requested = admitted.count || 1;
  if (requested > 1) meta.root_count = String(requested);
  sections.unshift(selection);
  length += selection.length + 4;
  const room = available - 2 * length - scratch;
  const metadata = capture(meta, Math.min(max - length, Math.floor(room / 4)), 128,
    { metadata: true, deadline, available: room });
  length += metadata.length;
  // D-352. Match Transport.select, including room for the per-root fallback
  // objects if the worker retires before sending the ordered evidence.
  const minimum = 75 + 126 * requested;
  if (minimum > max || 7 * minimum > available - 2 * length - scratch) throw resource;
  roots.count = requested;
  checkDeadline(deadline);
  const frame = new Uint8Array(length);
  const view = new DataView(frame.buffer);
  let offset = 0;
  function append(bytes) {
    checkDeadline(deadline);
    const size = byteLength.call(bytes);
    view.setUint32(offset, size, true);
    frame.set(bytes, offset + 4);
    offset += 4 + size;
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
// Loads always carry an ordered array. Calls carry a single observation.
function embedded(result, loading, convert, count = 1) {
  const unavailable = () => ({ examples_rerun: null, compiler_version: null, validation_cached: null,
    effective_limits: null, effects: null, grants: null });
  const trust = result.trust ?? (loading ? Array.from({ length: count }, unavailable) : unavailable());
  if (!result.ok || !convert) return { ...result, trust };
  return { ...checked(() => convert(result.value)), trust };
}

export async function loadLocked(...args) {
  return embedded(await startLoad(...args), true);
}

function startLoad(wasm, build, snapshot, policy, options = {}, expected = null) {
  const roots = { count: 1 };
  const started = performance.now();
  let frame, binary, reductions, max, frames, deadline, signal, trace, layout;
  try {
    reductions = limits(options, maxMessage, 128 * MiB - fixed, started, true);
    deadline = started + ceiling(reductions, "load_ms", maxTime);
    checkDeadline(deadline);
    signal = cancellation(options);
    trace = optional(options, "trace") === true;
    max = ceiling(reductions, "message_bytes", maxMessage);
    frames = ceiling(reductions, "frames", 128);
    const available = ceiling(reductions, "live_bytes", 128 * MiB) - fixed;
    if (!(wasm instanceof Uint8Array) || !(arrayBuffer.call(wasm) instanceof ArrayBuffer) ||
        typeof build !== "string" || build.length !== 64 || !/^[a-f0-9]{64}$/.test(build)) throw malformed;
    const size = byteLength.call(wasm);
    if (size > maxMessage) throw resource;
    const admitted = fixedView(wasm, size);
    frame = pack(snapshot, policy, reductions, max, available, deadline, expected, roots);
    checkDeadline(deadline);
    binary = new Uint8Array(admitted);
    checkDeadline(deadline);
  } catch (error) {
    return Promise.resolve(embedded(optionFailure(error), true, undefined, roots.count));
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
      if (!(reply.bytes instanceof Uint8Array) || byteLength.call(reply.bytes) > max) return fault();
      // Reserve the reply, decoded text, trace-free slice and parsed value together.
      const available = layout?.available - byteLength.call(reply.bytes) * 7;
      if (pending.output && available < 0) {
        if (!layout.terminal) return settle(failure(resource));
        // D-352: read only Outcome's reserved trust prefix. Preserve UTF-8
        // in the manifest version without handing the reply to TextDecoder.
        const bytes = reply.bytes.subarray(0, layout.terminal);
        const marker = encoder.encode(',"ok":');
        let prefix = "";
        for (let i = 0; i < bytes.length; i++) {
          const byte = bytes[i];
          if (byte === marker[0] && marker.every((b, j) => bytes[i + j] === b)) {
            const { trust } = JSON.parse(decodeURIComponent(prefix) + "}");
            return settle({ ...failure(resource), trust });
          }
          prefix += byte === 0x25 || byte >= 0x80 ? "%" + byte.toString(16) : String.fromCharCode(byte);
        }
        return fault();
      }
      const wire = decoder.decode(reply.bytes);
      // Diagnostics contain integer locations. Leave the trace (and all its
      // unquoted Velme numbers) in the byte-exact test result.
      const traceAt = wire.indexOf(',"trace":{');
      const result = JSON.parse(traceAt < 0 ? wire : wire.slice(0, traceAt) + "}");
      if (result.failure?.reason === "deadline") return retire("deadline");
      if (reply.operation === "load" && result.ok) {
        layout = result.value;
        return settle({ ok: true, value: program, trust: result.trust });
      }
      if (reply.operation === "load") {
        settle(pending.trace ? { ...result, wire } : result);
        retire();
        return;
      }
      if (result.ok && pending.output) {
        // Convert before settling so the call owns the reservation and deadline until completion.
        const budget = { available, deadline: pending.deadline, frames };
        const converted = checked(() => pending.output(result.value, budget));
        if (!converted.ok && converted.failure.reason === "deadline") return retire("deadline");
        return settle({ ...converted, trust: result.trust });
      }
      const outcome = result.ok ? { ok: true, value: exact(result.value), bytes: encoder.encode(result.value) }
        : { ok: false, failure: result.failure };
      if (result.failure?.diagnostics?.[0]?.code === "VL0611") {
        outcome.failure.trace = exact(wire, { trace: true }).trace;
      }
      if (pending.trace) outcome.wire = wire;
      settle({ ...outcome, trust: result.trust });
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
        if (signal) {
          EventTarget.prototype.addEventListener.call(signal, "abort", cancel, { once: true });
          if (aborted.call(signal)) return cancel();
        }
        submit();
      } catch (error) {
        if (error === "deadline") retire("deadline");
        else if (pending && error instanceof InvalidInput) settle(invalid(error));
        else if (pending) settle(failure(error === resource ? resource : malformed));
      }
    });
  }
  function invoke(slot, input, options = {}, schema) {
    const started = performance.now();
    let pairs, signal, trace;
    try {
      pairs = limits(options, max, layout.available, started);
      signal = cancellation(options);
      trace = optional(options, "trace") === true;
    } catch (error) {
      return Promise.resolve(optionFailure(error));
    }
    const deadline = started + ceiling(pairs, "run_ms", runTime);
    return request("call", signal, deadline, trace, () => {
      if (!Number.isSafeInteger(slot) || slot < 0 || slot > 0xffffffff) throw malformed;
      const available = layout.available;
      if (schema) pending.output = schema.output;
      const limits = capture(pairs, Math.min(max, Math.floor(available / 4)), 128,
        { metadata: true, deadline, available });
      const room = available - limits.length * 4;
      if (schema) schema.message = max - limits.length;
      const cap = Math.min(maxInput, max - limits.length, Math.floor(room / 3));
      let bytes, mode = 0;
      try {
        if (!schema && input instanceof Uint8Array) {
          if (!(arrayBuffer.call(input) instanceof ArrayBuffer)) throw malformed;
          if (byteLength.call(input) > maxInput) throw inputLimit;
          if (byteLength.call(input) > cap) throw resource;
          bytes = new Uint8Array(input);
        } else {
          bytes = capture(input, cap, frames,
            { schema, fields: layout.params[slot], records: layout.records, deadline, available: room });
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
  }
  const program = Object.freeze({
    async call(...args) { return embedded(await invoke(...args), false); },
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
  }).then(result => embedded(result, true, undefined, roots.count));
}

// Generated modules share validation code, but each owns its record identities.
const modules = new WeakMap();
const emptyApi = Object.freeze(Object.create(null));
function suffix(name) {
  const bytes = encoder.encode(name);
  const chunks = [];
  for (let i = 0; i < bytes.length; i += 4096) {
    chunks.push(Array.from(bytes.subarray(i, i + 4096), byte => byte.toString(16).padStart(2, "0")).join(""));
  }
  return chunks.join("");
}
// Option traps can throw arbitrary values, including revoked proxies. Avoid
// walking their prototypes when identifying our own diagnostics.
const invalidInputs = new WeakSet();
class InvalidInput extends Error {
  constructor(path, detail = "Invalid input at " + path) {
    super(path);
    invalidInputs.add(this);
    this.detail = detail;
  }
}

function optionFailure(error) {
  if (invalidInputs.has(error)) return invalid(error);
  return failure(["deadline", "cancelled", resource].includes(error) ? error : malformed);
}

function checked(action, reason = "invalid_input") {
  try { return { ok: true, value: action() }; }
  catch (error) {
    if (error === resource || error === inputLimit || error === listLimit) return failure(resource);
    if (error === "deadline") return failure(error);
    if (!(error instanceof InvalidInput)) return failure(malformed);
    return invalid(error, reason);
  }
}

function invalid(error, reason = "invalid_input") {
  const path = error instanceof InvalidInput ? error.message : "$";
  return { ok: false, failure: { kind: "refused", reason,
    diagnostics: [{ code: "VL0902", message: error instanceof InvalidInput ? error.detail : "Invalid input at " + path, path }] } };
}

// Read untrusted frames without converting a coefficient to Number or collapsing
// duplicate keys. Only canonical punctuation is permitted between tokens.
function readFrame(text, budget) {
  const token = /"(?:[^"\\]|\\.)*"|-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?|true|false|null/uy;
  let at = 0;

  function take(char) {
    if (text[at] !== char) return false;
    at++;
    return true;
  }
  function scalar(path) {
    token.lastIndex = at;
    const match = token.exec(text);
    if (!match) throw new InvalidInput(path);
    at = token.lastIndex;
    const value = match[0];
    if (value[0] === '"' || value === "true" || value === "false" || value === "null") return JSON.parse(value);
    const number = decimal(value);
    if (!number.ok || number.value.text !== value) throw new InvalidInput(path);
    return number.value;
  }
  function read(path, depth) {
    checkDeadline(budget.deadline);
    if ((budget.available -= 96) < 0) throw resource;
    if (depth >= budget.frames && (text[at] === "[" || text[at] === "{")) throw resource;
    if (take("[")) {
      const items = [];
      if (!take("]")) {
        do {
          if (items.length >= 10000) throw resource;
          items.push(read(path + "[" + items.length + "]", depth + 1));
        } while (take(","));
        if (!take("]")) throw new InvalidInput(path);
      }
      return items;
    }
    if (!take("{")) return scalar(path);
    const entries = new Map();
    if (!take("}")) {
      do {
        const key = scalar(path);
        if (typeof key !== "string" || !take(":")) throw new InvalidInput(path);
        if (128 + (path.length + key.length + 1) * 12 > Math.min(maxMessage, budget.available)) throw resource;
        const child = path + "." + key;
        if (entries.has(key)) throw new InvalidInput(child);
        entries.set(key, read(child, depth + 1));
      } while (take(","));
      if (!take("}")) throw new InvalidInput(path);
    }
    return Object.fromEntries(entries);
  }
  const result = read("$", 0);
  if (at !== text.length) throw malformed;
  return result;
}

function calendar(text) {
  if (text.length !== 10 || !/^\d{4}-\d\d-\d\d$/u.test(text)) return false;
  const [y, m, d] = text.split("-").map(Number);
  const leap = y % 4 === 0 && (y % 100 !== 0 || y % 400 === 0);
  return y > 0 && d > 0 && d <= [0,31,leap ? 29 : 28,31,30,31,30,31,31,30,31,30,31][m];
}

// D-345: count UTF-8 framing, tuple slots and expansion space without parsing JSON.
function descriptorSlots(body, slots) {
  Object.preventExtensions(slots);
  const count = arrayLength(slots);
  if (body.length + 4 > maxMessage) throw resource;
  let room = 128 * MiB - 16;
  room -= count * 96;
  if (room < 0) throw resource;
  let bytes = 4, depth = 0, quoted = false, escaped = false;
  for (const char of body) {
    const cp = char.codePointAt(0);
    const width = cp < 128 ? 1 : cp < 2048 ? 2 : cp < 65536 ? 3 : 4;
    bytes += width;
    room -= width * 4;
    // Top-level declaration names expand to several hex-suffixed exports.
    if (quoted && depth === 3) room -= width * 24;
    if (quoted) {
      if (escaped) escaped = false;
      else if (char === "\\") escaped = true;
      else if (char === '"') quoted = false;
    } else if (char === '"') quoted = true;
    else if (char === "[" || char === "{") {
      if (++depth > 128) throw resource;
      room -= depth === 3 ? 1024 : 96;
    } else if (char === "]" || char === "}") depth--;
    else if (char === ",") room -= 96;
    if (room < 0 || bytes > maxMessage) throw resource;
  }
  // Freezing also walks own keys, including non-index properties.
  function admitKeys(value) {
    if (Reflect.ownKeys(value).length * 96 > room) throw resource;
  }
  admitKeys(slots);
  const copy = [];
  for (let i = 0; i < count; i++) {
    const pair = data(slots, i);
    Object.preventExtensions(pair);
    if (arrayLength(pair) !== 2) throw malformed;
    admitKeys(pair);
    const slot = data(pair, 0);
    const name = data(pair, 1);
    if (!Number.isSafeInteger(slot) || slot < 0 || slot > 0xffffffff || typeof name !== "string") throw malformed;
    room -= name.length * 2;
    if (room < 0) throw resource;
    Object.freeze(pair);
    copy.push([String(slot), name]);
  }
  Object.freeze(slots);
  return copy;
}

export function defineBindings(bindings) {
  const previous = modules.get(bindings);
  if (previous) return previous.api;
  let format, body, digest, expected;
  try {
    Object.preventExtensions(bindings);
    if (Reflect.ownKeys(bindings).length * 96 > 128 * MiB) throw resource;
    body = data(bindings, "body");
    if (typeof body !== "string") throw malformed;
    format = data(bindings, "format");
    digest = data(bindings, "digest");
    if (typeof format !== "string" || typeof digest !== "string") throw malformed;
    if (format.length + digest.length > maxMessage) throw resource;
    expected = { body, digest, slots: descriptorSlots(body, data(bindings, "slots")) };
    Object.freeze(bindings);
  } catch (error) {
    // Keep malformed expectations deferred until core has admitted the lock.
    if (bindings === null || typeof bindings !== "object") return emptyApi;
    modules.set(bindings, { api: emptyApi, limited: error === resource, expected: { body: "[]", digest: "", slots: [] } });
    return emptyApi;
  }
  // Only interpret v1 tuples here. Core validates the original frame after lock admission.
  let doc;
  try { doc = JSON.parse(body); } catch { doc = null; }
  const tuples = (rows, size) => Array.isArray(rows) && rows.every(row =>
    Array.isArray(row) && row.length >= size && typeof row[0] === "string");
  const supported = Array.isArray(doc) && doc[0] === "velme-bindings/1" && doc[1] === 1 &&
    doc.length === 9 && tuples(doc[6], 3) && tuples(doc[7], 3) && tuples(doc[8], 4);
  const [roots, nodes, events] = supported ? doc.slice(6) : [[], [], []];
  const types = new Map(nodes.map(([name, kind, base]) => {
    const fields = kind === "record" ? base : kind === "where" && Array.isArray(base) ? base[1] : null;
    return [name, fields ? { __proto__: null, kind, fields, brand: new WeakSet() } :
      { __proto__: null, base: kind === "oneOf" ? "Text" : base, values: new WeakMap() }];
  }));

  const api = Object.create(null);
  // Capture checks each occurrence, including shared rows, against the same budget.
  function schema(type, raw = false, copy = false) {
    return { type, copy, check(frame) {
      const { value, path } = frame;
      if (frame.type[0] === "optional" && value === undefined) {
        throw new InvalidInput(path, "Use null for " + path + " instead of undefined");
      }
      if (frame.type[0] === "optional") {
        if (value === null) return;
        frame.type = frame.type[1];
      }
      const { type } = frame;
      if (type === "Number" && decimals.has(value)) return;
      if (type === "Boolean" && typeof value === "boolean") return;
      if (typeof value === "string" && (type === "Text" ||
          (type === "Date" && calendar(value)) || (type[0] === "literal" && type[1] === value))) return;
      if (type[0] === "list" && Array.isArray(value) && Object.getPrototypeOf(value) === Array.prototype) return;
      if (type[0] === "ref") {
        const node = types.get(type[1]);
        if (Object.hasOwn(node, "values")) {
          if (!raw) {
            if (!node.values.has(value)) throw new InvalidInput(path);
            frame.value = node.values.get(value);
          } else {
            if (node.base === "Text" ? typeof value !== "string" : !decimals.has(value)) throw new InvalidInput(path);
            frame.domain = node;
          }
          return;
        }
        if (!raw && !node.brand.has(value)) throw new InvalidInput(path);
        frame.fields = node.fields;
        frame.brand = node.brand;
      } else if (type[0] === "object") {
        frame.fields = type[1];
        frame.brand = Object.hasOwn(type, 2) ? type[2] : undefined;
        if (frame.brand && value && (brandedRecords.has(value) || Object.hasOwn(value, recordMarker))) {
          throw new InvalidInput(path);
        }
      }
      if (!frame.fields || decimals.has(value) || !value || typeof value !== "object" ||
          ![Object.prototype, null].includes(Object.getPrototypeOf(value))) throw new InvalidInput(path);
    } };
  }

  function scan(type, value, raw, copy, budget = { available: 128 * MiB, deadline: Infinity, frames: 128 }) {
    const shape = schema(type, raw, copy);
    const bytes = capture(value, maxInput, budget.frames, { schema: shape, ...budget });
    return { bytes, value: shape.value };
  }

  function constructor(id, type) {
    api[id] = value => checked(() => scan(type, value, false, true).value);
  }

  function codecs(id, type) {
    api["encode_" + id] = value => checked(() => scan(type, value, false, false).bytes);
    api["decode_" + id] = bytes => checked(() => {
      if (!(bytes instanceof Uint8Array) || !(arrayBuffer.call(bytes) instanceof ArrayBuffer)) throw malformed;
      const size = byteLength.call(bytes);
      if (size > maxInput) throw resource;
      const budget = { available: 128 * MiB - size * 5, deadline: Infinity, frames: 128 };
      const input = new Uint8Array(bytes);
      const { bytes: canonical, value } = scan(type, readFrame(decoder.decode(input), budget), true, true, budget);
      if (canonical.length !== input.length || canonical.some((b, i) => b !== input[i])) throw malformed;
      return value;
    }, malformed);
  }

  for (const [name, node] of types) {
    const id = suffix(name);
    if (Object.hasOwn(node, "values")) {
      api["c_" + id] = value => checked(() => boxDomain(node, scan(node.base, value, false, true).value));
      api["base_" + id] = value => checked(() => {
        if (!node.values.has(value)) throw new InvalidInput("$");
        return node.values.get(value);
      });
    } else {
      constructor("c_" + id, ["object", node.fields, node.brand]);
      if (node.kind === "where") api["base_" + id] = value => checked(() => {
        if (!node.brand.has(value)) throw new InvalidInput("$");
        // D-353: branded records already have frozen children and a non-enumerable marker.
        return Object.freeze(Object.assign(Object.create(null), value));
      });
    }
    codecs("t_" + id, ["ref", name]);
  }
  for (const [kind, , , payload] of events) {
    const id = "e_" + suffix(kind);
    const fields = [["kind", ["literal", kind]]];
    if (payload !== null) fields.push(["payload", payload]);
    constructor(id, ["object", fields]);
    codecs(id, ["object", fields]);
  }
  for (const [name, fields, output] of roots) {
    const id = suffix(name);
    constructor("i_" + id, ["object", fields]);
    codecs("i_" + id, ["object", fields]);
    codecs("g_" + id, output);
  }

  modules.set(bindings, { api, expected, format, wrap(handle) {
    const goals = Object.create(null);
    roots.forEach(([name, fields, output], slot) => {
      goals["g_" + suffix(name)] = async (input, options) => {
        const shape = schema(["object", fields]);
        shape.output = (text, budget) => {
          const result = scan(output, readFrame(text, budget), true, true, budget);
          checkDeadline(budget.deadline);
          return result;
        };
        const result = await handle.call(slot, input, options, shape);
        return result.ok ? { ...result, bytes: result.value.bytes, value: result.value.value } : result;
      };
    });
    return Object.freeze({ digest, goals: Object.freeze(goals), dispose: () => handle.dispose() });
  } });
  return Object.freeze(api);
}

export function createRuntime(wasm, build) {
  return Object.freeze({ async loadLocked(snapshot, bindings, policy, options = {}) {
    const module = modules.get(bindings);
    const wrap = result => embedded(result, true, module?.wrap);
    try {
      if (!module || ![undefined, "worker"].includes(optional(options, "transport"))) return wrap(failure(malformed));
    } catch { return wrap(failure(malformed)); }
    if (module.limited) return wrap(failure(resource));
    const result = await startLoad(wasm, build, snapshot, policy, options, module.expected);
    if (result.ok && module.format !== "velme-bindings/1") {
      result.value.dispose();
      const digest = module.expected.digest;
      return wrap({ ok: false, trust: result.trust,
        failure: { kind: "stale_binding", identities: { expected: digest, actual: digest } } });
    }
    return wrap(result);
  } });
}
