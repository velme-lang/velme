// Only the Node test's second instance of shell.ts imports this policy.
import { IntentTargets } from "../intent-policy.ts";
export { commitIntents } from "../intent-policy.ts";

class PanelTargets extends IntentTargets {
  owner(name) {
    this.onLookup?.(name);
    return super.owner(name);
  }
}

export const settingsPolicy = { panel: "fixture.panel", kinds: ["focus", "scroll"], max: 3, targets: new PanelTargets() };
export const local = ["fixture.title", "fixture.body", "fixture.end"];
export const trusted = { "trusted.style": "blue", "trusted.facts": "verified", consent: false, operation: "idle" };
export const applied = [];

export function prepare() {
  applied.length = 0;
  const { panel, targets } = settingsPolicy;
  targets.clear();
  let reads = 0;
  targets.onLookup = name => {
    if (name === "stale" && ++reads === 2) targets.set(name, { ...targets.get(name), owner: "another.panel" });
    if (name === "replaced") targets.set(name, targets.get(name));
  };
  // Include even forbidden bindings so omitting the host-only or ownership check is observable.
  for (const target of [...local, "foreign", "stale", "replaced", ...Object.keys(trusted)]) {
    targets.set(target, {
      owner: target === "foreign" ? "another.panel" : panel,
      prepare(kind) { return this.apply.bind(this, kind); },
      apply(kind) {
        applied.push({ kind, target });
        if (Object.hasOwn(trusted, target)) trusted[target] = kind;
      },
    });
  }
}
