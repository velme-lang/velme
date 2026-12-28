import type { Call, Failure, Options, Result } from "@velme/runtime";
import type { Port, Submission } from "@velme/svelte";
import type {
  Program,
  i_416476616e6365 as AdvanceInput,
  i_4261636b as BackInput,
  t_416e7377657273 as Answers,
  t_526567697374726174696f6e as Registration,
} from "../../../examples/workshop/generated/bindings.mjs";
import {
  c_416e7377657273 as makeAnswers,
  c_526567697374726174696f6e as makeRegistration,
  encode_t_526567697374726174696f6e as encodeRegistration,
} from "../../../examples/workshop/generated/bindings.mjs";
import {
  MAX_STATE_BYTES,
  isValidPage,
  validateDraftLengths,
  type AnswerField,
  type DraftAnswers,
} from "./draft.ts";

export type { Answers, Registration };

// Measured max across all 43 workshop cases is 171 fuel; 200,000 gives ample headroom.
const STEP_FUEL = 200_000;
export const CALL_LIMITS: Readonly<Record<string, number>> = Object.freeze({
  max_fuel: STEP_FUEL,
  max_run_fuel: STEP_FUEL,
  run_ms: 2_000,
});

export const LOAD_LIMITS: Readonly<Record<string, number>> = Object.freeze({
  load_ms: 30_000,
});

export type WorkshopEvent =
  | { readonly kind: "advance"; readonly draft: AdvanceInput["draft"] }
  | { readonly kind: "back"; readonly draft: BackInput["draft"] }
  | { readonly kind: "start_over" };

export type PortFailure =
  | Failure
  | { readonly kind: "refused"; readonly reason: "draft_too_long"; readonly field: AnswerField; readonly max: number }
  | { readonly kind: "refused"; readonly reason: "invalid_page"; readonly page: string }
  | { readonly kind: "limit"; readonly reason: "state_too_large"; readonly bytes: number; readonly max: number };

export type Outcome =
  | { readonly kind: "committed"; readonly state: Registration }
  | { readonly kind: "ignored" }
  | { readonly kind: "cancelled" }
  | { readonly kind: "failed"; readonly failure: PortFailure }
  | { readonly kind: "disposed" };

export type ProgramLoader = (options: Options) => Promise<Result<Program>>;

export type FormPort = Port<Registration, WorkshopEvent, Outcome> & {
  warmup(): Promise<Result<void>>;
};

export function createInitialRegistration(): Registration {
  const answers = makeAnswers({ name: "", attendance: "", kit: "", grouping: "", team: "" });
  if (!answers.ok) throw new Error("failed to build initial answers");
  const registration = makeRegistration({ page: "attendance", answers: answers.value, problem: "" });
  if (!registration.ok) throw new Error("failed to build initial registration");
  return registration.value;
}

export function createAnswers(draft: Readonly<DraftAnswers>): Result<Answers> {
  return makeAnswers({ ...draft });
}

function lengthFailure(answers: Answers): PortFailure | null {
  const check = validateDraftLengths(answers);
  return check.ok ? null : { kind: "refused", reason: "draft_too_long", field: check.field, max: check.max };
}

// Fixed kind -> goal map, never dispatching by goal name (AC-EMB-18, AC-EMB-19).
function invokeGoal(
  goals: Program["goals"],
  state: Registration,
  event: WorkshopEvent,
  options: Options,
): Call<Registration> {
  switch (event.kind) {
    case "advance": return goals.g_416476616e6365({ state, draft: event.draft }, options);
    case "back": return goals.g_4261636b({ state, draft: event.draft }, options);
    case "start_over": return goals.g_53746172744f766572({ state }, options);
  }
}

// Matches runtime.mjs retire(...) reasons: only these terminate the Worker and require a reload.
export function isRetiringFailure(failure: Failure): boolean {
  if (failure.kind === "runtime_error" && failure.reason === "transport") return true;
  if (failure.kind === "limit" && failure.reason === "deadline") return true;
  if (failure.kind === "refused" && (failure.reason === "cancelled" || failure.reason === "disposed")) {
    return true;
  }
  return false;
}

const DISPOSED_OUTCOME: Outcome = Object.freeze({ kind: "disposed" });
const IGNORED_OUTCOME: Outcome = Object.freeze({ kind: "ignored" });
const CANCELLED_OUTCOME: Outcome = Object.freeze({ kind: "cancelled" });
const TRANSPORT_FAILURE: Failure = Object.freeze({ kind: "runtime_error", reason: "transport" });
const DISPOSED_FAILURE: Failure = Object.freeze({ kind: "refused", reason: "disposed" });

type PendingRequest = {
  readonly event: WorkshopEvent;
  readonly controller: AbortController;
  callingProgram: Program | null;
  settle(outcome: Outcome): void;
};

type PendingLoad = {
  readonly controller: AbortController;
  promise: Promise<Result<Program>>;
};

export function createFormPort(
  loadProgram: ProgramLoader,
  initial: Registration = createInitialRegistration(),
): FormPort {
  const listeners = new Set<(snapshot: Registration) => void>();
  let committed: Registration = initial;
  let program: Program | null = null;
  let loading: PendingLoad | null = null;
  let active: PendingRequest | null = null;
  let disposed = false;

  function disposeProgram(current: Program | null): void {
    if (current) {
      try { current.dispose(); } catch {}
    }
  }

  function ensureProgram(): Promise<Result<Program>> {
    if (disposed) return Promise.resolve({ ok: false, failure: DISPOSED_FAILURE });
    if (program !== null) return Promise.resolve({ ok: true, value: program });
    if (loading !== null) return loading.promise;

    const controller = new AbortController();
    const promise = Promise.resolve().then(async (): Promise<Result<Program>> => {
      try {
        if (disposed) return { ok: false, failure: DISPOSED_FAILURE };
        const result = await loadProgram({ signal: controller.signal, limits: LOAD_LIMITS });
        if (!result.ok) return result;
        const loaded = result.value;
        if (disposed) {
          disposeProgram(loaded);
          return { ok: false, failure: DISPOSED_FAILURE };
        }
        program = loaded;
        return { ok: true, value: loaded };
      } catch {
        return { ok: false, failure: TRANSPORT_FAILURE };
      } finally {
        loading = null;
      }
    });
    loading = { controller, promise };
    return promise;
  }

  // Detach the old worker and publish the next owner before any synchronous callback.
  function cancelRequest(req: PendingRequest, replacement: PendingRequest | null = null): void {
    if (active !== req) return;
    active = replacement;
    const current = req.callingProgram;
    if (current) program = null;
    req.settle(CANCELLED_OUTCOME);
    if (current) {
      req.controller.abort();
      disposeProgram(current);
    }
  }

  function fail(req: PendingRequest, failure: PortFailure, retire = false): void {
    if (active !== req) return;
    active = null;
    const current = retire ? program : null;
    if (retire) program = null;
    req.settle({ kind: "failed", failure });
    disposeProgram(current);
  }

  function validateCommit(next: Registration, reportedBytes?: Uint8Array): PortFailure | null {
    if (!isValidPage(next.page)) {
      return { kind: "refused", reason: "invalid_page", page: next.page };
    }
    if (reportedBytes && reportedBytes.byteLength > MAX_STATE_BYTES) {
      return { kind: "limit", reason: "state_too_large", bytes: reportedBytes.byteLength, max: MAX_STATE_BYTES };
    }
    const encoded = encodeRegistration(next);
    if (!encoded.ok) return encoded.failure;
    if (encoded.value.byteLength > MAX_STATE_BYTES) {
      return { kind: "limit", reason: "state_too_large", bytes: encoded.value.byteLength, max: MAX_STATE_BYTES };
    }
    return lengthFailure(next.answers);
  }

  async function runRequest(req: PendingRequest): Promise<void> {
    const loaded = await ensureProgram();
    if (active !== req) return;
    if (!loaded.ok) return fail(req, loaded.failure);

    req.callingProgram = loaded.value;
    let next: Registration;
    try {
      const result = await invokeGoal(loaded.value.goals, committed, req.event, {
        signal: req.controller.signal,
        limits: { ...CALL_LIMITS },
      });
      if (active !== req) return;
      if (!result.ok) {
        const failure = result.failure;
        return fail(req, failure, isRetiringFailure(failure));
      }
      next = result.value;
      const error = validateCommit(next, result.bytes);
      if (error) return fail(req, error);
    } catch {
      return fail(req, TRANSPORT_FAILURE, true);
    }
    if (active !== req) return;
    committed = next;
    active = null;
    req.settle({ kind: "committed", state: next });
    for (const listener of [...listeners]) {
      if (!listeners.has(listener)) continue;
      try { listener(next); } catch { /* A subscriber cannot undo a commit. */ }
    }
  }

  function immediate(outcome: Outcome): Submission<Outcome> {
    return { result: Promise.resolve(outcome), cancel() {} };
  }

  function submit(input: WorkshopEvent): Submission<Outcome> {
    if (disposed) return immediate(DISPOSED_OUTCOME);
    const kind = input.kind;
    // Read the caller's object before deciding who owns the slot. A getter can re-enter.
    const event: WorkshopEvent = kind === "start_over" ? { kind } : { kind, draft: input.draft };
    if (disposed) return immediate(DISPOSED_OUTCOME);
    if (event.kind !== "start_over") {
      if (active) return immediate(IGNORED_OUTCOME);
      const failure = lengthFailure(event.draft);
      if (disposed) return immediate(DISPOSED_OUTCOME);
      if (active) return immediate(IGNORED_OUTCOME);
      if (failure) return immediate({ kind: "failed", failure });
    }
    let resolveOutcome!: (outcome: Outcome) => void;
    const result = new Promise<Outcome>((resolve) => {
      resolveOutcome = resolve;
    });
    const req: PendingRequest = {
      event,
      controller: new AbortController(),
      callingProgram: null,
      settle: resolveOutcome,
    };
    if (active) cancelRequest(active, req);
    else active = req;
    if (active === req) void runRequest(req);
    return { result, cancel: () => cancelRequest(req) };
  }

  function onCommit(receive: (snapshot: Registration) => void): () => void {
    if (disposed) return () => {};
    listeners.add(receive);
    return () => {
      listeners.delete(receive);
    };
  }

  function dispose(): void {
    if (disposed) return;
    disposed = true;
    const request = active;
    const pendingLoad = loading;
    const current = program;
    active = null;
    loading = null;
    program = null;
    listeners.clear();
    request?.settle(DISPOSED_OUTCOME);
    request?.controller.abort();
    pendingLoad?.controller.abort();
    disposeProgram(current);
  }

  async function warmup(): Promise<Result<void>> {
    const loaded = await ensureProgram();
    if (!loaded.ok) return { ok: false, failure: loaded.failure };
    return { ok: true, value: undefined };
  }

  return {
    initial,
    disposed: DISPOSED_OUTCOME,
    submit,
    onCommit,
    dispose,
    warmup,
  };
}
