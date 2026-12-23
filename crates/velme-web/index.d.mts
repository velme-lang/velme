declare const decimalBrand: unique symbol;
export type Decimal = Readonly<{ text: string; [decimalBrand]: true }>;
export type Trust = {
  examples_rerun: boolean | null;
  compiler_version: string | null;
  validation_cached: boolean | null;
  effective_limits: Readonly<Record<string, number>> | null;
  effects: string[] | null;
  grants: string[] | null;
};
export type HostReason = "busy" | "cancelled" | "disposed" | "deadline" | "resource_limit" |
  "malformed_frame" | "unsupported_type" | "transport" | "invalid_input";
type Span = Readonly<{ start: number; end: number; line: number; column: number }>;
export type JsonDiagnostic = Readonly<{
  code: string; severity: "error" | "warning"; message: string; file: string; span: Span;
  labels: readonly Readonly<{ span: Span; text: string }>[]; notes: readonly string[]; help?: string;
  input?: readonly (string | number)[];
}>;
export type ValueDiagnostic = Readonly<{ code: "VL0902"; message: string; path: string }>;
export type Diagnostic = JsonDiagnostic | ValueDiagnostic;
export type StoppedTrace = Readonly<{
  stopped: true; stopped_by: string; goal: Readonly<{
    failure: { code: "VL0611" }; inputs: readonly { name: string; value: unknown }[];
    calls: readonly unknown[]; checks: readonly unknown[];
  }>;
}>;
type Native = { reason?: never; diagnostics: readonly [JsonDiagnostic, ...JsonDiagnostic[]] };
type Host<R extends HostReason> = { reason: R; diagnostics?: never };
export type Failure =
  | ({ kind: "refused" } & (Native | Host<"busy" | "cancelled" | "disposed" | "unsupported_type">
      | { reason: "invalid_input" | "malformed_frame"; diagnostics?: readonly [ValueDiagnostic] }))
  | ({ kind: "limit" } & ((Native & { trace?: StoppedTrace })
      | (Host<"deadline" | "resource_limit"> & { trace?: never })))
  | ({ kind: "runtime_error" } & (Native | Host<"transport">))
  | { kind: "stale_binding"; identities: Readonly<{ expected: string; actual: string }> };
type Failed = { ok: false; failure: Failure };
export type Result<T> = { ok: true; value: T } | Failed;
export type Call<T> = Promise<({ ok: true; value: T; bytes: Uint8Array } | Failed) & { trust: Trust }>;
export type Options = { signal?: AbortSignal; limits?: Record<string, number | string> };
export type Snapshot = { path: Uint8Array; source: Uint8Array; config?: Uint8Array; lock: Uint8Array;
  artifacts: readonly (readonly [Uint8Array, Uint8Array])[] };
export type Policy = { roots: readonly string[]; events?: readonly (readonly [string,string,string,string|null])[] };
declare const program: unique symbol;
export type Bindings<P> = Readonly<{ format: "velme-bindings/1"; body: string; digest: string;
  slots: readonly (readonly [number,string])[]; [program]: P }>;
export function decimal(text: string): Result<Decimal>;
export function createRuntime(wasm: Uint8Array, build: string): {
  loadLocked<P>(snapshot: Snapshot, bindings: Bindings<P>, policy: Policy, options?: Options & { transport?: "worker" }):
    Promise<Result<P> & { trust: readonly Trust[] }>;
};
