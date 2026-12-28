import { createRuntime, type Options, type Policy, type Result, type Snapshot } from "@velme/runtime";
import { LOAD_LIMITS } from "./form-port.ts";
import { bindings, type Program } from "../../../examples/workshop/generated/bindings.mjs";
declare const __WORKSHOP_INTEGRITY__: { snapshotSha256: string; wasmSha256: string; wasmUrl: string };

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });

const SNAPSHOT_URL = "/program/snapshot.json";

const TRANSPORT_FAILURE = Object.freeze({ kind: "runtime_error", reason: "transport" } as const);
const MALFORMED_FAILURE = Object.freeze({ kind: "refused", reason: "malformed_frame" } as const);

type VerifiedAssets = Readonly<{
  wasm: Uint8Array;
  build: string;
  snapshot: Snapshot;
  policy: Policy;
}>;

async function sha256Hex(bytes: Uint8Array<ArrayBuffer>): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

async function fetchVerifiedBytes(url: string, expectedSha256: string, signal?: AbortSignal): Promise<Uint8Array | null> {
  const response = await fetch(url, { cache: "no-store", credentials: "same-origin", signal });
  if (!response.ok) return null;
  const bytes = new Uint8Array(await response.arrayBuffer());
  const actual = await sha256Hex(bytes);
  if (actual !== expectedSha256) return null;
  return bytes;
}

function parseSnapshot(bytes: Uint8Array): { snapshot: Snapshot; policy: Policy } | null {
  try {
    const doc: unknown = JSON.parse(decoder.decode(bytes));
    if (!doc || typeof doc !== "object") return null;
    const record = doc as Record<string, unknown>;
    if (
      Object.keys(record).length !== 5 ||
      typeof record.path !== "string" ||
      typeof record.source !== "string" ||
      typeof record.lock !== "string" ||
      !Array.isArray(record.artifacts) ||
      !record.policy ||
      typeof record.policy !== "object"
    ) {
      return null;
    }
    const artifacts: (readonly [Uint8Array, Uint8Array])[] = [];
    for (const pair of record.artifacts) {
      if (!Array.isArray(pair) || pair.length !== 2 || typeof pair[0] !== "string" || typeof pair[1] !== "string") {
        return null;
      }
      artifacts.push([encoder.encode(pair[0]), encoder.encode(pair[1])]);
    }
    const rawPolicy = record.policy as Record<string, unknown>;
    if (Object.keys(rawPolicy).length !== 1 || !Array.isArray(rawPolicy.roots) || !rawPolicy.roots.every((r) => typeof r === "string")) {
      return null;
    }
    return {
      snapshot: {
        path: encoder.encode(record.path),
        source: encoder.encode(record.source),
        lock: encoder.encode(record.lock),
        artifacts,
      },
      policy: { roots: [...rawPolicy.roots] },
    };
  } catch {
    return null;
  }
}

// Script files fetched from the same origin aren't independently trusted; we do not invent an SRI scheme.
// Snapshot and WASM bytes are verified against compiled-in SHA-256 digests before loadLocked is called,
// and kept in memory. Recovery may refetch only the versioned pure-worker.mjs and velme_web.js.
export function createBrowserLoader(): (options: Options) => Promise<Result<Program>> {
  let verified: VerifiedAssets | null = null;

  return async function loadProgram(options: Options): Promise<Result<Program>> {
    try {
      if (verified === null) {
        const { snapshotSha256, wasmSha256, wasmUrl } = __WORKSHOP_INTEGRITY__;
        const timeout = AbortSignal.timeout(LOAD_LIMITS.load_ms);
        const signal = options.signal ? AbortSignal.any([options.signal, timeout]) : timeout;
        const [snapshotBytes, wasmBytes] = await Promise.all([
          fetchVerifiedBytes(SNAPSHOT_URL, snapshotSha256, signal),
          fetchVerifiedBytes(wasmUrl, wasmSha256, signal),
        ]);
        if (!snapshotBytes || !wasmBytes) {
          return { ok: false, failure: MALFORMED_FAILURE };
        }
        const parsed = parseSnapshot(snapshotBytes);
        if (!parsed) {
          return { ok: false, failure: MALFORMED_FAILURE };
        }
        verified = Object.freeze({
          wasm: wasmBytes,
          build: wasmSha256,
          snapshot: parsed.snapshot,
          policy: parsed.policy,
        });
      }
      const runtime = createRuntime(verified.wasm, verified.build);
      const loaded = await runtime.loadLocked(verified.snapshot, bindings, verified.policy, {
        transport: "worker",
        ...options,
      });
      if (!loaded.ok) return { ok: false, failure: loaded.failure };
      return { ok: true, value: loaded.value };
    } catch {
      return { ok: false, failure: TRANSPORT_FAILURE };
    }
  };
}
