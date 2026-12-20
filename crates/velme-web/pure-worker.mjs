// Only the pure entry point is reachable on this port.
import { initSync, glueBuild, Pure } from "./velme_web.js";

const port = typeof self === "undefined" ? (await import("node:worker_threads")).parentPort : self;
let program, instance, binding, last = 0;
async function receive(message) {
  const { protocol, build, sequence, operation } = message;
  if (protocol !== "velme-pure/1" || build !== glueBuild || !Number.isSafeInteger(sequence) || sequence <= last) throw Error("bad handshake");
  last = sequence;
  let bytes;
  if (operation === "hello" && sequence === 1) {
    const digest = await crypto.subtle.digest("SHA-256", message.binary);
    if (Array.from(new Uint8Array(digest), (n) => n.toString(16).padStart(2, "0")).join("") !== build) throw Error("runtime build");
    initSync({ module: message.binary });
    program = new Pure();
    ({ instance, binding } = message);
  } else {
    if (message.instance !== instance || message.binding !== binding) throw Error("wrong instance");
    if (operation === "load" && sequence === 2) bytes = program.load(message.frame);
    else if (operation === "call" && sequence > 2) bytes = program.call(message.slot, message.input, message.limits, message.trace, message.mode);
    else throw Error("bad operation");
  }
  port.postMessage({ protocol, build, sequence, operation, instance, binding, bytes }, bytes ? [bytes.buffer] : []);
}
function handle(message) {
  receive(message).catch((error) => { setTimeout(() => { throw error; }, 0); });
}
if (port.on) port.on("message", handle);
else port.onmessage = ({ data }) => handle(data);
