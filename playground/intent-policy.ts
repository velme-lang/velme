import { reportSubscriberError } from "./state.ts";

// R-WEB-03. Targets are host bindings, never selectors supplied by a reply.
type Kind = "focus" | "scroll";
type Target = { readonly owner: string; prepare(kind: Kind): () => void };
type Effect = { target: string; binding: Target; apply: () => void };
type Policy = {
  panel: string;
  kinds: readonly Kind[];
  max: number;
  targets: IntentTargets;
};

/** Queue ownership changes requested by synchronous commit or focus listeners (D-328). */
export class IntentTargets {
  #bindings = new Map<string, Target>();
  #pending?: (() => void)[];

  get size() { return this.#bindings.size; }
  get(name: string) { return this.#bindings.get(name); }
  owner(name: string) { return this.#bindings.get(name)?.owner; }
  set(name: string, target: Target) {
    const binding = Object.freeze({ ...target });
    this.#change(() => this.#bindings.set(name, binding));
  }
  clear() { this.#change(() => this.#bindings.clear()); }

  #change(change: () => void) {
    if (this.#pending) this.#pending.push(change);
    else change();
  }

  batch(effects: Effect[], run: () => boolean) {
    if (this.#pending) return false;
    // A later ownership lookup can replace an earlier binding. No more host callbacks until commit.
    for (const { target, binding } of effects) {
      if (this.#bindings.get(target) !== binding) return false;
    }
    const pending: (() => void)[] = [];
    this.#pending = pending;
    try { return run(); }
    finally {
      this.#pending = undefined;
      for (const change of pending) change();
    }
  }
}

const hostOnly = new Set(["trusted.style", "trusted.facts", "consent", "operation"]);
export const settingsPolicy: Policy = Object.freeze({
  panel: "settings", kinds: Object.freeze([]), max: 0, targets: new IntentTargets(),
});

function prepare(policy: Policy, bytes: string) {
  const list: unknown = JSON.parse(bytes);
  if (!Array.isArray(list) || list.length > policy.max) return;

  const intents: { kind: Kind; target: string }[] = [];
  for (const item of list) {
    if (!item || typeof item !== "object") return;
    const { kind, target } = item;
    if ((kind !== "focus" && kind !== "scroll") || !policy.kinds.includes(kind) ||
        typeof target !== "string" || hostOnly.has(target)) return;
    intents.push({ kind, target });
  }
  if (JSON.stringify(intents) !== bytes) return;

  const effects: Effect[] = [];
  for (const { kind, target } of intents) {
    const binding = policy.targets.get(target);
    if (!binding || policy.targets.owner(target) !== policy.panel) return;
    const apply = binding.prepare(kind);
    if (typeof apply !== "function") return;
    effects.push({ target, binding, apply });
  }
  for (const { target } of effects) {
    if (policy.targets.owner(target) !== policy.panel) return;
  }
  return effects;
}

/** Validate the whole batch before the synchronous Stage 0 commit (D-328). */
export function commitIntents(policy: Policy, bytes: string, commit: () => boolean, publish: () => void): boolean {
  let effects;
  try { effects = prepare(policy, bytes); } catch { return false; }
  if (!effects) return false;

  return policy.targets.batch(effects, () => {
    try { if (!commit()) return false; } catch { return false; }
    // Acceptance is final. Isolate a broken host listener from later effects and lane settlement.
    for (const effect of effects) {
      try { effect.apply(); } catch (error) { reportSubscriberError(error); }
    }
    publish();
    return true;
  });
}
